import { describe, expect, it } from "vitest";

import { claimsBrowserAccelerator, claimsNativeDefault, routeKeyDown } from "./keyboardRoute";
import { isPageCommand } from "../panel/viewports";

describe("keyboard range routing", () => {
  it("treats Shift and Ctrl+Shift range page commands as page-sized", () => {
    expect(isPageCommand("select.range_page_up")).toBe(true);
    expect(isPageCommand("select.range_page_down")).toBe(true);
    expect(isPageCommand("cursor.page_up")).toBe(true);
    expect(isPageCommand("cursor.page_down")).toBe(true);
    expect(isPageCommand("select.range_down")).toBe(false);
    expect(isPageCommand("cursor.down")).toBe(false);
  });

  it("claims native defaults for pane Shift and Ctrl+Shift nav keys", () => {
    for (const key of ["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End"]) {
      expect(
        claimsNativeDefault({
          key,
          ctrlKey: false,
          shiftKey: true,
          altKey: false,
        }),
      ).toBe(true);
      expect(
        claimsNativeDefault({
          key,
          ctrlKey: true,
          shiftKey: true,
          altKey: false,
        }),
      ).toBe(true);
    }
  });

  it("still claims unmodified nav keys and Ctrl+C/X/V", () => {
    expect(
      claimsNativeDefault({
        key: "ArrowDown",
        ctrlKey: false,
        shiftKey: false,
        altKey: false,
      }),
    ).toBe(true);
    for (const key of ["c", "x", "v"]) {
      expect(
        claimsNativeDefault({
          key,
          ctrlKey: true,
          shiftKey: false,
          altKey: false,
        }),
      ).toBe(true);
    }
  });

  it("does not claim Shift+letter or Alt+nav, so editors keep those keys", () => {
    expect(
      claimsNativeDefault({
        key: "Home",
        ctrlKey: false,
        shiftKey: true,
        altKey: false,
      }),
    ).toBe(true);
    expect(
      claimsNativeDefault({
        key: "a",
        ctrlKey: false,
        shiftKey: true,
        altKey: false,
      }),
    ).toBe(false);
    expect(
      claimsNativeDefault({
        key: "ArrowDown",
        ctrlKey: false,
        shiftKey: false,
        altKey: true,
      }),
    ).toBe(false);
  });

  // Regression: an unclaimed F5 reloaded WebView2 mid-`file.copy` (white
  // window) and Tauri replayed the aborted invoke — two queued copies.
  it("claims F5 before any early return, even from an editable target", async () => {
    const k = (key: string, mods: Partial<{ ctrlKey: boolean; altKey: boolean; shiftKey: boolean }> = {}) =>
      ({ key, ctrlKey: false, altKey: false, shiftKey: false, ...mods });
    expect(claimsBrowserAccelerator(k("F5"))).toBe(true);
    expect(claimsBrowserAccelerator(k("F5", { ctrlKey: true }))).toBe(true);
    expect(claimsBrowserAccelerator(k("r", { ctrlKey: true }))).toBe(true);
    expect(claimsBrowserAccelerator(k("p", { ctrlKey: true }))).toBe(true);
    expect(claimsBrowserAccelerator(k("P", { ctrlKey: true, shiftKey: true }))).toBe(true);
    expect(claimsBrowserAccelerator(k("j", { ctrlKey: true }))).toBe(true);
    expect(claimsBrowserAccelerator(k("s", { ctrlKey: true }))).toBe(true);
    expect(claimsBrowserAccelerator(k("u", { ctrlKey: true }))).toBe(true);
    expect(claimsBrowserAccelerator(k("F4", { altKey: true }))).toBe(false);
    expect(claimsBrowserAccelerator(k("p", { altKey: true }))).toBe(false);
    expect(claimsBrowserAccelerator(k("c", { ctrlKey: true }))).toBe(false);
    expect(claimsBrowserAccelerator(k("F12"))).toBe(false);
    expect(claimsBrowserAccelerator(k("r"))).toBe(false);
    expect(claimsBrowserAccelerator(k("p"))).toBe(false);

    let prevented = false;
    const input = { tagName: "INPUT" };
    await routeKeyDown(
      { ...k("F5"), target: input, preventDefault: () => (prevented = true) },
      {} as Parameters<typeof routeKeyDown>[1],
    );
    expect(prevented).toBe(true);

    let printPrevented = false;
    await routeKeyDown(
      { ...k("p", { ctrlKey: true }), target: input, preventDefault: () => (printPrevented = true) },
      {} as Parameters<typeof routeKeyDown>[1],
    );
    expect(printPrevented).toBe(true);
  });
});
