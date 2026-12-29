import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

describe("FilePanel bounded lifecycle wiring", () => {
  it("renders lifecycle, rows, and exact total from the one current window", () => {
    expect(source).toContain("const rows = () => initialReading() ? [] : window_()?.rows ?? [];");
    expect(source).toContain("const state = () => panelState(failure(), window_());");
    expect(source).toContain("panelStatus(state(), filterMatchStatus(chrome()?.filter ?? null, window_()))");
  });

  it("keeps one stable polite status, a separate failure alert, and the row list mounted", () => {
    expect(source.match(/role="status"/g)).toHaveLength(1);
    expect(source).toContain('data-testid={`pane-${props.side}-status`}');
    expect(source).toContain('data-testid={`pane-${props.side}-listing-error`}');
    expect(source).toContain('role="alert"');
    expect(source).toContain("classList={{");
    expect(source).toContain('"panel__status--slow": state().kind === "slow"');
    expect(source).not.toContain('<p class="panel__streaming">');
  });

  it("preserves the focusable virtual list and positional row nodes", () => {
    expect(source).toContain('data-testid={paneRowsTestId(props.side)}');
    expect(source).toContain('role="listbox"');
    expect(source).toContain('aria-label={`${paneLabel()} files`}');
    expect(source).toContain('tabindex="0"');
    expect(source).toContain('<Index each={positioned()}>');
    expect(source).toContain('role="option"');
    expect(source).toContain('aria-selected={displayedSelected(entry().row,entry().index)}');
  });
});
