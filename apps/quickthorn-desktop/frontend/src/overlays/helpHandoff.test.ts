import { describe, expect, it, vi, type Mock } from "vitest";

import { initialHelpFilters, type HelpFilters } from "./help";
import { HelpKeymapHandoff } from "./helpHandoff";

function browsing(): HelpFilters {
  return { query: "swap", category: "panes", unassignedOnly: false };
}

interface HandoffSpies {
  closeHelp: Mock<() => void>;
  openHelp: Mock<(filters: HelpFilters, focusCommandId: string | null) => void>;
  openKeymap: Mock<(commandId: string | null) => void>;
  closeSettings: Mock<() => Promise<void>>;
  restoreOrigin: Mock<() => void>;
}

function harness(overrides: Partial<HandoffSpies> = {}) {
  const deps: HandoffSpies = {
    closeHelp: vi.fn<() => void>(),
    openHelp: vi.fn<(filters: HelpFilters, focusCommandId: string | null) => void>(),
    openKeymap: vi.fn<(commandId: string | null) => void>(),
    closeSettings: vi.fn<() => Promise<void>>(async () => undefined),
    restoreOrigin: vi.fn<() => void>(),
    ...overrides,
  };
  return { handoff: new HelpKeymapHandoff(deps), deps };
}

describe("Help ↔ Keymap handoff", () => {
  it("closes Help before Keymap opens, carrying the exact command id", () => {
    const { handoff, deps } = harness();
    const order: string[] = [];
    deps.closeHelp.mockImplementation(() => order.push("close-help"));
    deps.openKeymap.mockImplementation(() => order.push("open-keymap"));

    handoff.customize(browsing(), "panel.swap");

    expect(order).toEqual(["close-help", "open-keymap"]);
    expect(deps.openKeymap).toHaveBeenCalledWith("panel.swap");
    expect(handoff.active()).toBe(true);
    expect(handoff.targetCommandId()).toBe("panel.swap");
  });

  it("supports a general Keymap visit with no target command", () => {
    const { handoff, deps } = harness();
    handoff.customize(initialHelpFilters(), null);
    expect(deps.openKeymap).toHaveBeenCalledWith(null);
    expect(handoff.targetCommandId()).toBeNull();
    expect(handoff.active()).toBe(true);
  });

  it("restores Help's filters and focus target on Back, after Settings closes", async () => {
    const { handoff, deps } = harness();
    const order: string[] = [];
    deps.closeSettings.mockImplementation(async () => {
      order.push("close-settings");
    });
    deps.openHelp.mockImplementation(() => order.push("open-help"));

    handoff.customize(browsing(), "panel.swap");
    await handoff.back();

    expect(order).toEqual(["close-settings", "open-help"]);
    expect(deps.openHelp).toHaveBeenCalledWith(browsing(), "panel.swap");
    expect(handoff.active()).toBe(false);
  });

  it("keeps the remembered filters immune to later mutation of the caller's object", async () => {
    const { handoff, deps } = harness();
    const live = browsing();
    handoff.customize(live, "panel.swap");
    live.query = "changed";
    live.category = "files";
    await handoff.back();
    expect(deps.openHelp).toHaveBeenCalledWith(browsing(), "panel.swap");
  });

  it("does nothing when Back is invoked outside a Help-originated visit", async () => {
    const { handoff, deps } = harness();
    await handoff.back();
    expect(deps.closeSettings).not.toHaveBeenCalled();
    expect(deps.openHelp).not.toHaveBeenCalled();
  });

  it("ends the visit on Done and hands the workspace back its origin", () => {
    const { handoff, deps } = harness();
    handoff.customize(browsing(), "panel.swap");
    handoff.done();
    expect(deps.restoreOrigin).toHaveBeenCalledOnce();
    expect(handoff.active()).toBe(false);
    expect(handoff.targetCommandId()).toBeNull();
    expect(deps.openHelp).not.toHaveBeenCalled();
  });

  it("resets an independently dismissed Help to its initial filters", () => {
    const { handoff } = harness();
    handoff.customize(browsing(), "panel.swap");
    expect(handoff.reset()).toEqual(initialHelpFilters());
    expect(handoff.active()).toBe(false);
  });

  it("marks the Back gap, where neither dialog is modal, so chords stay suppressed", async () => {
    let released!: () => void;
    const gate = new Promise<void>((resolve) => {
      released = resolve;
    });
    const { handoff } = harness({ closeSettings: vi.fn<() => Promise<void>>(() => gate) });

    handoff.customize(browsing(), "panel.swap");
    // Customize hands straight over inside one tick — no gap to cover.
    expect(handoff.transitioning()).toBe(false);

    const back = handoff.back();
    expect(handoff.transitioning()).toBe(true);
    released();
    await back;
    expect(handoff.transitioning()).toBe(false);
  });
});
