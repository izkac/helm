import { readFileSync } from "node:fs";
import { createEffect, createRoot, createSignal } from "solid-js";
import { describe, expect, it } from "vitest";
import type { PaneChromeSnapshot, WindowResult } from "../generated/api";
import { createTabBoundPanelProjection } from "./tabBoundPanelProjection";

const chrome = (path: string, filter?: string): PaneChromeSnapshot => ({
  breadcrumbs: [{ label: path, target: path }],
  path,
  provider_kind: "Virtual",
  provider_label: "Fixture",
  sort_key: "Name",
  sort_direction: "Asc",
  ...(filter === undefined ? {} : { filter }),
});

const windowResult = (name: string): WindowResult => ({
  complete: true,
  cursor_index: 0,
  enumeration_phase: "Complete",
  generation: 1,
  listing_error: null,
  total: 1,
  rows: [{ name, size: 1, mtime: 0, is_dir: false, is_symlink: false, is_hidden: false, selected: false }],
});

describe("tab-bound FilePanel projection", () => {
  it("makes tab A chrome, window, and held request unavailable while tab B is delayed", async () => {
    const fixture = createRoot((dispose) => {
      const [activeTab, setActiveTab] = createSignal(1);
      const state = createTabBoundPanelProjection(activeTab);
      return { dispose, setActiveTab, state };
    });
    fixture.state.publish(1, chrome("/tab-a"), windowResult("a.txt"), { offset: 20, len: 20 });

    let navigateTarget: string | undefined;
    const clickVisibleBreadcrumb = () => { navigateTarget = fixture.state.chrome()?.breadcrumbs[0]?.target; };
    clickVisibleBreadcrumb();
    expect(navigateTarget).toBe("/tab-a");

    let releaseTabB!: () => void;
    const tabB = new Promise<void>((release) => { releaseTabB = release; }).then(() => {
      fixture.state.publish(2, chrome("/tab-b"), windowResult("b.txt"), { offset: 0, len: 20 });
    });
    fixture.setActiveTab(2);

    navigateTarget = undefined;
    clickVisibleBreadcrumb();
    expect(fixture.state.chrome()).toBeNull();
    expect(fixture.state.window()).toBeNull();
    expect(fixture.state.held()).toBeNull();
    expect(navigateTarget).toBeUndefined();

    releaseTabB();
    await tabB;
    expect(fixture.state.chrome()?.path).toBe("/tab-b");
    expect(fixture.state.window()?.rows[0]?.name).toBe("b.txt");
    expect(fixture.state.held()).toEqual({ offset: 0, len: 20 });
    fixture.dispose();

    const filePanel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
    expect(filePanel).toContain("const projectionState = createTabBoundPanelProjection(() => props.tab)");
    expect(filePanel).toContain("const window_ = projectionState.window");
    expect(filePanel).toContain("const chrome = projectionState.chrome");
    expect(filePanel).toContain("const held = projectionState.held");
  });

  it("starts a delayed tab with an empty draft and ignores a late old-tab publication", () => {
    const fixture = createRoot((dispose) => {
      const [activeTab, setActiveTab] = createSignal(1);
      const state = createTabBoundPanelProjection(activeTab);
      return { dispose, setActiveTab, state };
    });
    fixture.state.publish(1, chrome("/tab-a", "foo"), windowResult("a.txt"), { offset: 0, len: 20 }, true);
    expect(fixture.state.draft()).toBe("foo");

    fixture.setActiveTab(2);
    expect(fixture.state.draft()).toBe("");
    fixture.state.editDraft(`${fixture.state.draft()}x`);
    expect(fixture.state.draft()).toBe("x");

    fixture.state.publish(1, chrome("/tab-a", "late-a"), windowResult("late-a.txt"), { offset: 20, len: 20 }, true);
    expect(fixture.state.draft()).toBe("x");
    expect(fixture.state.chrome()).toBeNull();

    // The typed-but-uncommitted draft survives a fresh publish whose
    // committed filter differs — commits are debounced and lag typing, and
    // overwriting here ate keystrokes. A commit matching the draft cleans
    // it; after that, fresh publishes own the value again.
    fixture.state.publish(2, chrome("/tab-b", "committed-b"), windowResult("b.txt"), { offset: 0, len: 20 }, true);
    expect(fixture.state.draft()).toBe("x");
    expect(fixture.state.chrome()?.path).toBe("/tab-b");
    fixture.state.publish(2, chrome("/tab-b", "x"), windowResult("b.txt"), { offset: 0, len: 20 }, true);
    expect(fixture.state.draft()).toBe("x");
    fixture.state.publish(2, chrome("/tab-b", "external"), windowResult("b.txt"), { offset: 0, len: 20 }, true);
    expect(fixture.state.draft()).toBe("external");
    fixture.dispose();

    const filePanel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
    expect(filePanel).toContain("const draft = projectionState.draft");
    expect(filePanel).toContain("projectionState.editDraft(event.currentTarget.value)");
    expect(filePanel).toContain("projectionState.publish(projection.tab, projection.chrome, projection.window, request, chromeFresh)");
  });

  it("does not notify chrome subscribers when only the window updates", () => {
    let chromeRuns = 0;
    let windowRuns = 0;
    const sharedChrome = chrome("/tab-a");
    const fixture = createRoot((dispose) => {
      const [activeTab] = createSignal(1);
      const state = createTabBoundPanelProjection(activeTab);
      createEffect(() => {
        state.chrome();
        chromeRuns += 1;
      });
      createEffect(() => {
        state.window();
        windowRuns += 1;
      });
      return { dispose, state };
    });
    fixture.state.publish(1, sharedChrome, windowResult("a.txt"), { offset: 0, len: 20 }, true);
    const chromeAfterFirst = chromeRuns;
    const windowAfterFirst = windowRuns;
    fixture.state.publish(1, sharedChrome, windowResult("b.txt"), { offset: 20, len: 20 }, false);
    expect(chromeRuns).toBe(chromeAfterFirst);
    expect(windowRuns).toBe(windowAfterFirst + 1);
    fixture.dispose();
  });
});
