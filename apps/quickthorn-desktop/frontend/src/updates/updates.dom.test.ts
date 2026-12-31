/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { UpdateNotice } from "../overlays/UpdateNotice";
import type { UpdateStatus } from "./native";
import { createUpdates, type Updates } from "./updates";

const newer = (latest = "0.9.4"): UpdateStatus => ({ current: "0.9.3", latest, available: true, url: "" });
const native = {
  automatic: vi.fn<() => Promise<UpdateStatus | null>>(),
  check: vi.fn<() => Promise<UpdateStatus>>(),
  skip: vi.fn<(version: string) => Promise<void>>(),
  openRelease: vi.fn<(version: string) => Promise<void>>(),
};
const HOUR = 60 * 60 * 1000;
let updates: Updates;
let stop: () => void;
let dispose: () => void;
const text = () => document.querySelector(".statusbar__reconnect-reason")?.textContent ?? null;
const button = (id: string) => document.querySelector<HTMLButtonElement>(`[data-testid="update-${id}"]`);

beforeEach(() => {
  vi.useFakeTimers();
  native.automatic.mockReset().mockResolvedValue(null);
  native.check.mockReset().mockResolvedValue({ ...newer("0.9.3"), available: false });
  native.skip.mockReset().mockResolvedValue();
  native.openRelease.mockReset().mockResolvedValue();
  updates = createUpdates(native);
  dispose = render(() => createComponent(UpdateNotice, { updates }), document.body);
  stop = updates.start();
});
afterEach(() => { stop(); dispose(); vi.useRealTimers(); document.body.replaceChildren(); });

it("looks after startup and every hour, and says nothing without news", async () => {
  expect(native.automatic).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(10_000);
  expect(native.automatic).toHaveBeenCalledTimes(1);
  native.automatic.mockRejectedValueOnce(new Error("broken"));
  await vi.advanceTimersByTimeAsync(HOUR);
  expect(native.automatic).toHaveBeenCalledTimes(2);
  expect(text()).toBeNull();
  stop();
  await vi.advanceTimersByTimeAsync(3 * HOUR);
  expect(native.automatic).toHaveBeenCalledTimes(2);
});

it("announces a newer version, opens its page, and stays dismissed until a later one", async () => {
  native.automatic.mockResolvedValue(newer());
  await vi.advanceTimersByTimeAsync(10_000);
  expect(text()).toBe("Quickthorn 0.9.4 is available. You have 0.9.3.");
  button("open")!.click();
  expect(native.openRelease).toHaveBeenCalledWith("0.9.4");
  updates.settle();
  expect(text()).not.toBeNull();
  button("dismiss")!.click();
  await vi.advanceTimersByTimeAsync(HOUR);
  expect(text()).toBeNull();
  expect(native.skip).not.toHaveBeenCalled();
  native.automatic.mockResolvedValue(newer("0.9.5"));
  await vi.advanceTimersByTimeAsync(HOUR);
  expect(text()).toContain("0.9.5");
});

it("skips a version, and says when that could not be saved", async () => {
  native.automatic.mockResolvedValue(newer());
  await vi.advanceTimersByTimeAsync(10_000);
  native.skip.mockRejectedValueOnce("Cannot remember the skipped version: disk full");
  button("skip")!.click();
  await vi.advanceTimersByTimeAsync(0);
  expect(native.skip).toHaveBeenCalledWith("0.9.4");
  expect(text()).toBe("Cannot remember the skipped version: disk full");
});

it("a requested check always answers, and a finished answer leaves with the next command", async () => {
  const checking = updates.check();
  expect(text()).toBe("Checking for updates…");
  expect(button("dismiss")).toBeNull();
  void updates.check();
  await checking;
  expect(native.check).toHaveBeenCalledTimes(1);
  expect(text()).toBe("Quickthorn 0.9.3 is up to date.");
  expect(button("open")).toBeNull();
  updates.settle();
  expect(text()).toBeNull();
  native.check.mockRejectedValueOnce("Cannot reach GitHub.");
  await updates.check();
  expect(text()).toBe("Cannot reach GitHub.");
});

it("shows a version the user asked about even after dismissing it", async () => {
  native.automatic.mockResolvedValue(newer());
  await vi.advanceTimersByTimeAsync(10_000);
  button("dismiss")!.click();
  native.check.mockResolvedValueOnce(newer());
  await updates.check();
  expect(text()).toContain("0.9.4 is available");
});

it("switching the setting off removes the news and ignores an answer on its way", async () => {
  native.automatic.mockResolvedValue(newer());
  await vi.advanceTimersByTimeAsync(10_000);
  updates.settingChanged(false);
  expect(text()).toBeNull();
  let answer!: (status: UpdateStatus) => void;
  native.automatic.mockReturnValueOnce(new Promise((resolve) => { answer = resolve; }));
  updates.settingChanged(true);
  updates.settingChanged(false);
  answer(newer());
  await vi.advanceTimersByTimeAsync(0);
  expect(text()).toBeNull();
});
