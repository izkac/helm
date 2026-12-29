import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

describe("reconnect notice action contract", () => {
  it("uses two native, keyboard-reachable buttons", () => {
    const component = readFileSync(
      new URL("./overlays/ReconnectNotice.tsx", import.meta.url),
      "utf8",
    );

    expect(component.match(/<button type="button"/g)).toHaveLength(2);
    expect(component).not.toMatch(/tabindex/i);
    expect(component).not.toMatch(/disabled/i);
  });

  it("opens only the existing Connections overlay and dismisses through launch state", () => {
    const main = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");
    const start = main.indexOf("<ReconnectNotice");
    const wiring = main.slice(start, main.indexOf("/>", start) + 2);

    expect(wiring).toContain("onOpenConnections={() => setConnectionsOpen(true)}");
    expect(wiring).toContain(
      "onDismiss={() => setReconnectNotice(dismissReconnectNotice)}",
    );
    expect(wiring).not.toMatch(/connections\.connect|execute\(|dispatch\(|retry/i);
  });
});
