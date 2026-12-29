import { afterEach, expect, it, vi } from "vitest";
import { createReconciledPaneRefresh, observeClipboardOwnership } from "./ownership";
const flush = async () => { for (let i=0;i<8;i++) await Promise.resolve(); };
afterEach(() => vi.useRealTimers());
it("observes an unpasted offer, bounds overlapping owner reads, and stops after cleanup", async () => {
  vi.useFakeTimers();
  let release!: (changed: boolean) => void;
  const reconcile = vi.fn(() => new Promise<boolean>(resolve => { release = resolve; }));
  const changed = vi.fn();
  const failed = vi.fn();
  const listeners = new Map<string, EventListener>();
  const host = {setInterval, clearInterval,
    addEventListener: (name: string, listener: EventListener) => listeners.set(name, listener),
    removeEventListener: (name: string) => listeners.delete(name),
  } as unknown as Window;
  const stop = observeClipboardOwnership({reconcile}, changed, failed, host);
  vi.advanceTimersByTime(5000);
  listeners.get("focus")!(new Event("focus"));
  expect(reconcile).toHaveBeenCalledTimes(1);
  release(true); await flush();
  expect(changed).toHaveBeenCalledTimes(1);
  vi.advanceTimersByTime(1000);
  expect(reconcile).toHaveBeenCalledTimes(2);
  stop(); release(true); await flush();
  vi.advanceTimersByTime(5000);
  expect(changed).toHaveBeenCalledTimes(1);
  expect(reconcile).toHaveBeenCalledTimes(2);
  expect(listeners.has("focus")).toBe(false);
  expect(failed).not.toHaveBeenCalled();
});
it("refreshes both visible tabs only after core reconciliation and coalesces requests", async () => {
  let release!: (snapshot: {left:{active_tab:number};right:{active_tab:number}}) => void;
  const read = vi.fn(() => new Promise<{left:{active_tab:number};right:{active_tab:number}}>(resolve => {release=resolve;}));
  const invalidate = vi.fn();
  const failed = vi.fn();
  const refresh = createReconciledPaneRefresh(read, invalidate, failed);
  refresh(); refresh(); refresh();
  expect(read).toHaveBeenCalledTimes(1);
  expect(invalidate).not.toHaveBeenCalled();
  release({left:{active_tab:3},right:{active_tab:9}}); await flush();
  expect(invalidate.mock.calls).toEqual([[3],[9]]);
  expect(read).toHaveBeenCalledTimes(2);
  release({left:{active_tab:4},right:{active_tab:10}}); await flush();
  expect(invalidate.mock.calls).toEqual([[3],[9],[4],[10]]);
  expect(failed).not.toHaveBeenCalled();
});
