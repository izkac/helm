import { resolve } from "node:path";

import { startDesktop, stopDesktop, type RunningDesktop } from "./helpers/app.ts";
import { expect, test } from "./fixtures.ts";

const PLACEHOLDER_MARKER = "quickthorn-frontend-not-built";
const WINDOW_TIMEOUT_MS = 60_000;

let desktop: RunningDesktop | undefined;

test.beforeAll(async () => {
  const selectedBinary = process.env.QUICKTHORN_DESKTOP_BIN;
  if (!selectedBinary) throw new Error("QUICKTHORN_DESKTOP_BIN must select the exact debug e2e binary");
  desktop = await startDesktop();
  expect(resolve(desktop.binary)).toBe(resolve(selectedBinary));
});

test.afterAll(async () => {
  if (desktop) await stopDesktop(desktop.process);
  desktop = undefined;
});

test.describe("responsive layout in the real WebKit product", () => {
  test.use({ mode: "tauri" });

  test("fits the opening native viewport without horizontal overflow", async ({ tauriPage }) => {
    test.setTimeout(120_000);
    if (!desktop) throw new Error("quickthorn-desktop did not start");

    const page = await tauriPage.waitForWindow(
      (window) => window.label === "main" || window.visible,
      { timeout: WINDOW_TIMEOUT_MS },
    );
    expect((await page.content()).includes(PLACEHOLDER_MARKER)).toBe(false);
    await page.waitForSelector('[data-testid="pane-left"]', 30_000);
    await expect(page.getByTestId("function-key-bar")).toBeVisible({ timeout: 20_000 });

    const geometry = (await page.evaluate(`(() => {
      const required = (selector) => {
        const element = document.querySelector(selector);
        if (!(element instanceof HTMLElement)) throw new Error('missing layout element: ' + selector);
        const rect = element.getBoundingClientRect();
        return {
          selector,
          left: rect.left,
          right: rect.right,
          width: rect.width,
          clientWidth: element.clientWidth,
          scrollWidth: element.scrollWidth,
        };
      };

      const app = document.querySelector('.app');
      if (!(app instanceof HTMLElement)) throw new Error('missing root app');
      const visibleAppRows = Array.from(app.children).flatMap((element, index) => {
        if (!(element instanceof HTMLElement)) return [];
        const rect = element.getBoundingClientRect();
        if (rect.width === 0 || rect.height === 0) return [];
        return [{
          selector: element.getAttribute('data-testid') || element.className || element.tagName + ':' + index,
          left: rect.left,
          right: rect.right,
          width: rect.width,
          clientWidth: element.clientWidth,
          scrollWidth: element.scrollWidth,
        }];
      });

      return {
        viewportWidth: window.innerWidth,
        tolerance: Math.max(1 / window.devicePixelRatio, Number.EPSILON),
        document: {
          clientWidth: document.documentElement.clientWidth,
          scrollWidth: document.documentElement.scrollWidth,
        },
        body: required('body'),
        app: required('.app'),
        panes: required('.panes'),
        leftPane: required('[data-testid="pane-left"]'),
        separator: required('[data-testid="pane-separator"]'),
        rightPane: required('[data-testid="pane-right"]'),
        functionKeyBar: required('[data-testid="function-key-bar"]'),
        visibleAppRows,
      };
    })()`)) as unknown as {
      viewportWidth: number;
      tolerance: number;
      document: { clientWidth: number; scrollWidth: number };
      body: LayoutBox;
      app: LayoutBox;
      panes: LayoutBox;
      leftPane: LayoutBox;
      separator: LayoutBox;
      rightPane: LayoutBox;
      functionKeyBar: LayoutBox;
      visibleAppRows: LayoutBox[];
    };

    expect(geometry.document.clientWidth).toBe(geometry.viewportWidth);
    expect(geometry.document.scrollWidth).toBeLessThanOrEqual(
      geometry.viewportWidth + geometry.tolerance,
    );

    for (const box of [
      geometry.body,
      geometry.app,
      geometry.panes,
      geometry.leftPane,
      geometry.separator,
      geometry.rightPane,
      geometry.functionKeyBar,
      ...geometry.visibleAppRows,
    ]) {
      expect(box.left, `${box.selector} starts outside the viewport`).toBeGreaterThanOrEqual(
        -geometry.tolerance,
      );
      expect(box.right, `${box.selector} ends outside the viewport`).toBeLessThanOrEqual(
        geometry.viewportWidth + geometry.tolerance,
      );
      expect(box.scrollWidth, `${box.selector} has horizontal overflow`).toBeLessThanOrEqual(
        box.clientWidth + geometry.tolerance,
      );
    }

    expect(
      geometry.leftPane.width + geometry.separator.width + geometry.rightPane.width,
    ).toBeCloseTo(geometry.panes.width, 0);
    expect(geometry.leftPane.left).toBeCloseTo(geometry.panes.left, 0);
    expect(geometry.leftPane.right).toBeCloseTo(geometry.separator.left, 0);
    expect(geometry.separator.right).toBeCloseTo(geometry.rightPane.left, 0);
    expect(geometry.rightPane.right).toBeCloseTo(geometry.panes.right, 0);
  });
});

interface LayoutBox {
  selector: string;
  left: number;
  right: number;
  width: number;
  clientWidth: number;
  scrollWidth: number;
}
