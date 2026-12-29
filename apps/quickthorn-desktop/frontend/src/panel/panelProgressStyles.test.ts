import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

function ruleBody(selector: string): string {
  const start = styles.indexOf(`${selector} {`);
  expect(start, `${selector} exists in base.css`).toBeGreaterThanOrEqual(0);
  const open = styles.indexOf("{", start);
  const close = styles.indexOf("}", open);
  return styles.slice(open + 1, close);
}

describe("panel working-indicator viewport overlay", () => {
  it("owns the remaining panel height outside the scrolling listbox", () => {
    const body = ruleBody(".panel__listing-viewport");
    expect(body).toMatch(/position:\s*relative/);
    expect(body).toMatch(/flex:\s*1/);
    expect(body).toMatch(/min-height:\s*0/);
  });

  it("centres the state without affecting layout or taking row input", () => {
    const body = ruleBody(".panel__listing-state");
    expect(body).toMatch(/position:\s*absolute/);
    expect(body).toMatch(/inset:\s*0/);
    expect(body).toMatch(/place-items:\s*center/);
    expect(body).toMatch(/pointer-events:\s*none/);
  });

  it("bounds the spinner instead of stretching a progress track", () => {
    const body = ruleBody(".panel__listing-spinner");
    expect(body).toMatch(/width:\s*1rem/);
    expect(body).toMatch(/height:\s*1rem/);
    expect(body).toMatch(/border-radius:\s*50%/);
  });
});
