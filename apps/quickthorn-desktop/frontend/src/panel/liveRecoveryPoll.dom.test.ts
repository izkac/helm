/** @vitest-environment jsdom */
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, it, vi } from "vitest";
import type { WorkspaceSnapshot } from "../generated/api";
import { createDesktopRecoveryPoll } from "./liveRecoveryPoll";

afterEach(() => vi.useRealTimers());

it("observes remote loss while the pane is holding its settled window", async () => {
  vi.useFakeTimers();
  const local = { active_tab: 4, tabs: [{ tab: 4, route: { kind: "file", path: "/" } }] };
  const live = {
    tab: 3, route: { kind: "file", path: "/remote", remote: {
      protocol: "smb", host: "fixture", share: "test", relative_path: "",
    } },
  };
  const [workspace, setWorkspace] = createSignal({
    left: local, right: { active_tab: 3, tabs: [live] },
  } as WorkspaceSnapshot);
  let disconnected = false;
  const refresh = vi.fn(async () => {
    if (disconnected) {
      setWorkspace({
        ...workspace(),
        right: { ...workspace().right, tabs: [{
          ...workspace().right.tabs[0]!,
          route: { kind: "unavailable", path: "/remote", cause: "unreachable_host" },
        }] },
      });
    }
  });
  const dispose = render(() => {
    createDesktopRecoveryPoll(workspace, () => [], refresh);
    return null;
  }, document.createElement("div"));
  try {
    disconnected = true;
    await vi.advanceTimersByTimeAsync(2000);
    expect(workspace().right.tabs[0]?.route.kind).toBe("unavailable");
    await vi.advanceTimersByTimeAsync(10_000);
    expect(refresh).toHaveBeenCalledTimes(1);
  } finally {
    dispose();
  }
});
