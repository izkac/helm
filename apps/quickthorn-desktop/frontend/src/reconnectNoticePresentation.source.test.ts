import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

describe("desktop reconnect notice presentation", () => {
  it("renders the connections diagnostic once as a compact statusbar notice", () => {
    const component = readFileSync(
      new URL("./overlays/ReconnectNotice.tsx", import.meta.url),
      "utf8",
    );
    const main = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");
    const styles = readFileSync(new URL("./styles/base.css", import.meta.url), "utf8");

    expect(component).toContain('class="statusbar__reconnect-notice"');
    expect(component).toContain("Saved connections");
    expect(component).toContain("Dismiss");
    expect(main).toContain("loadReconnectNotice(");
    expect(main).toContain("diagnostics.connectionsError");
    expect(main).toContain("<ReconnectNotice");
    expect(styles).toContain(".statusbar__reconnect-notice");
    expect(styles).toContain("overflow-wrap: anywhere");
  });
});
