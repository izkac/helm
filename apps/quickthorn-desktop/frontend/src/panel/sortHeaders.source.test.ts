import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const filePanel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const controller = readFileSync(new URL("./paneChromeController.ts", import.meta.url), "utf8");
const model = readFileSync(new URL("./sortHeaders.ts", import.meta.url), "utf8");

describe("sort header structural contract", () => {
  it("keeps sorting in core and preserves the virtualized scroller", () => {
    expect(filePanel).toContain("<Index each={positioned()}");
    expect(filePanel).toContain("paneRowsTestId(props.side)");
    expect(filePanel).not.toMatch(/\.sort\s*\(/);
    expect(filePanel).not.toContain("SetSort");
    expect(filePanel).not.toContain("sendCoreCommand");
    expect(filePanel).not.toContain("aria-sort");
    expect(filePanel).not.toMatch(/createSignal<Sort(Key|Direction)/);
    expect(model).not.toContain("SetSort");
  });

  it("renders native pane-labelled buttons with stable hooks", () => {
    expect(filePanel).toContain('role="group"');
    expect(filePanel).toContain("aria-label={`${paneLabel()} sort controls`}");
    expect(filePanel).toContain('aria-pressed={header.pressed}');
    expect(filePanel).toContain('data-testid={paneSortTestId(props.side, header.key)}');
    expect(filePanel).toContain('<button');
    expect(filePanel).toContain("onClick={() => void sortByHeader(header.key)}");
    expect(controller).toContain("return gateway.addressed({ ...intent, mutation: sortHeaderCommand(key) });");
  });
});
