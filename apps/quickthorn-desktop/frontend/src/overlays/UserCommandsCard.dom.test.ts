// @vitest-environment jsdom
import { describe, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import type { UserCommandDefinition, UserCommandsSnapshot } from "../generated/api";
import { UserCommandsCard } from "./UserCommandsCard";
import {
  UserCommandConfirmDialog,
  type PendingUserCommandConfirm,
} from "./UserCommandConfirmDialog";
import { searchSettings } from "./settingsSearch";

describe("UserCommandsCard", () => {
  it("renders explanation with Applies immediately and reset disclosure, adds a VCS preset, toggles pin, and resets", async () => {
    const host = document.createElement("div");
    document.body.appendChild(host);

    const savedCalls: UserCommandDefinition[][] = [];
    const pinnedCalls: string[][] = [];
    const snapshot: UserCommandsSnapshot = {
      commands: [
        {
          id: "git-status",
          title: "Git: Status (short)",
          program: "git",
          args: ["status", "-sb"],
          cwd: { kind: "active_dir" },
          run_mode: "capture",
          confirm: false,
          pinned: false,
        },
      ],
      path: "C:\\Users\\test\\AppData\\Roaming\\quickthorn\\commands.toml",
      load_error: null,
    };

    const dispose = render(
      () =>
        UserCommandsCard({
          snapshot,
          pinnedCommands: [],
          onSaveCommands: async (defs) => {
            savedCalls.push(defs);
          },
          onSetPinnedCommands: async (pins) => {
            pinnedCalls.push(pins);
          },
        }),
      host,
    );

    try {
      expect(host.textContent).toContain("Applies immediately.");
      expect(host.textContent).toContain("clears all saved");
      expect(host.textContent).toContain("Git: Status (short)");

      const pinBtn = host.querySelector<HTMLButtonElement>('[data-testid="user-cmd-pin-git-status"]');
      expect(pinBtn).not.toBeNull();
      pinBtn!.click();
      await Promise.resolve();
      expect(pinnedCalls).toEqual([["user:git-status"]]);

      const presetBtn = host.querySelector<HTMLButtonElement>('[data-testid="user-cmd-preset-svn-update"]');
      expect(presetBtn).not.toBeNull();
      presetBtn!.click();
      await Promise.resolve();
      expect(savedCalls).toHaveLength(1);
      expect(savedCalls[0]?.some((d) => d.id === "svn-update")).toBe(true);

      const resetBtn = host.querySelector<HTMLButtonElement>('[data-testid="user-cmd-reset"]');
      expect(resetBtn).not.toBeNull();
      resetBtn!.click();
      await Promise.resolve();
      expect(savedCalls[savedCalls.length - 1]).toEqual([]);

      const foundByToml = searchSettings("commands.toml");
      expect(foundByToml.some((e) => e.id === "tools.user-commands")).toBe(true);
      const foundByPin = searchSettings("pinned");
      expect(foundByPin.some((e) => e.id === "tools.user-commands")).toBe(true);
    } finally {
      dispose();
      host.remove();
    }
  });
});

describe("UserCommandConfirmDialog", () => {
  it("opens as a modal dialog, focuses Cancel, dismisses on cancel event, and confirms on Run click", () => {
    const showModalSpy = vi.fn(function (this: HTMLDialogElement) {
      this.setAttribute("open", "");
    });
    const closeSpy = vi.fn(function (this: HTMLDialogElement) {
      this.removeAttribute("open");
    });
    const origShowModal = HTMLDialogElement.prototype.showModal;
    const origClose = HTMLDialogElement.prototype.close;
    HTMLDialogElement.prototype.showModal = showModalSpy;
    HTMLDialogElement.prototype.close = closeSpy;

    const host = document.createElement("div");
    document.body.appendChild(host);
    const pending: PendingUserCommandConfirm = {
      plan: {
        id: "git-push",
        title: "Git: Push",
        program: "git",
        args: ["push"],
        cwd: "S:\\Projects\\quickthorn",
        run_mode: "capture",
        dry_run: false,
        target_count: 1,
        uses_list_file: false,
      },
    };
    const confirmed: PendingUserCommandConfirm[] = [];
    let cancelled = 0;

    const dispose = render(
      () =>
        UserCommandConfirmDialog({
          pending,
          onConfirm: (p) => confirmed.push(p),
          onCancel: () => {
            cancelled += 1;
          },
        }),
      host,
    );

    try {
      expect(showModalSpy).toHaveBeenCalledTimes(1);
      const cancelBtn = host.querySelector<HTMLButtonElement>('[data-testid="user-command-confirm-cancel"]');
      expect(document.activeElement).toBe(cancelBtn);

      const dialog = host.querySelector<HTMLDialogElement>('[data-testid="user-command-confirm-dialog"]');
      expect(dialog).not.toBeNull();
      dialog!.dispatchEvent(new Event("cancel", { cancelable: true }));
      expect(cancelled).toBe(1);
      expect(confirmed).toHaveLength(0);
    } finally {
      dispose();
    }

    const dispose2 = render(
      () =>
        UserCommandConfirmDialog({
          pending,
          onConfirm: (p) => confirmed.push(p),
          onCancel: () => {
            cancelled += 1;
          },
        }),
      host,
    );

    try {
      const runBtn = host.querySelector<HTMLButtonElement>('[data-testid="user-command-confirm-run"]');
      expect(runBtn).not.toBeNull();
      runBtn!.click();
      expect(confirmed).toHaveLength(1);
      expect(confirmed[0]?.plan.id).toBe("git-push");
    } finally {
      dispose2();
      host.remove();
      HTMLDialogElement.prototype.showModal = origShowModal;
      HTMLDialogElement.prototype.close = origClose;
    }
  });
});
