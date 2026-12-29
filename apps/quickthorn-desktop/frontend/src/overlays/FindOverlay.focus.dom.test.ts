/** @vitest-environment jsdom */
/**
 * UX-01 (2026-11-20 desktop audit): starting a search disables the form, and
 * WebView2 drops the focused name field to the page body. Plain keys then
 * reached nothing. Focus must stay inside Find — on the results once shown.
 */
import { afterEach, expect, it, vi } from "vitest";
import { createFindController } from "./find";
import { findBackend } from "./findTestBackend";
import { byTestId, clickTestId, mountFind, mountWith, settle, typeInto, unmountAll } from "./findOverlayHarness";

afterEach(() => unmountAll());

it("keeps focus inside Find after a search starts with focus dropped to the body", async () => {
  mountFind({ hits: [{ path: "/search/a.txt" }], activePanePath: "/search" });
  await settle();
  await typeInto("find-name-input", "txt");
  // What a disabled focused field does in the real webview.
  (document.activeElement as HTMLElement | null)?.blur();
  expect(document.activeElement).toBe(document.body);
  await clickTestId("find-start");
  await settle();
  const overlay = byTestId("find-overlay");
  expect(document.activeElement).not.toBe(document.body);
  expect(overlay.contains(document.activeElement)).toBe(true);
  expect(document.activeElement).toBe(byTestId("find-results"));
});

it("keeps criteria fields enabled and avoids forced style/scroll reads when starting on wide layout", async () => {
  let releaseStart!: () => void;
  let starts = 0;
  const backend = findBackend({ hits: [{ path: "/search/a.txt" }] });
  const controller = createFindController({
    query: (q) => backend.query(q),
    dispatch: async (cmd) => {
      if (typeof cmd === "object" && "Execute" in cmd && cmd.Execute.id === "find.start") {
        starts += 1;
        await new Promise<void>((resolve) => { releaseStart = resolve; });
      }
      return backend.dispatch(cmd);
    },
    pollMs: 60_000,
  });
  // Wide desktop layout: the narrow-only views tablist is hidden (`display: none`).
  const origStyle = window.getComputedStyle;
  const styleSpy = vi.spyOn(window, "getComputedStyle").mockImplementation((el, pseudo) => {
    const res = origStyle.call(window, el, pseudo);
    if (el instanceof HTMLElement && el.classList.contains("find-overlay__views")) {
      return { ...res, display: "none" } as CSSStyleDeclaration;
    }
    return res;
  });
  try {
    mountWith(controller, { activePanePath: "/search" });
    await settle();
    await typeInto("find-name-input", "txt");
    styleSpy.mockClear();

    const list = byTestId("find-results");
    let scrollReads = 0;
    Object.defineProperty(list, "scrollTop", {
      configurable: true,
      get() { scrollReads += 1; return 0; },
      set() {},
    });

    byTestId<HTMLButtonElement>("find-start").click();
    await settle();
    expect(byTestId<HTMLButtonElement>("find-start").disabled).toBe(true);
    expect(byTestId<HTMLInputElement>("find-name-input").disabled).toBe(false);
    expect(byTestId<HTMLInputElement>("find-content-input").disabled).toBe(false);
    // Enter in a field that stayed enabled must not start a second search.
    byTestId("find-name-input").closest("form")!.requestSubmit();
    await settle();
    expect(starts).toBe(1);
    releaseStart();
    await settle();
    expect(byTestId<HTMLButtonElement>("find-start").disabled).toBe(false);
    expect(styleSpy).not.toHaveBeenCalled();
    expect(scrollReads).toBe(0);
  } finally {
    styleSpy.mockRestore();
  }
});
