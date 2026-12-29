/** @vitest-environment jsdom */
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ManagedWiringItem, ManagedWiringReport, ManagedWiringRequest, Query } from "../generated/api";
import { ManagedToolWiring } from "./ManagedToolWiring";

const { query } = vi.hoisted(() => ({ query: vi.fn() }));
vi.mock("../api", () => ({ query }));

let dispose: (() => void) | undefined;

afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.innerHTML = "";
});

function wiringItem(id: string, label: string, state: ManagedWiringItem["state"], extra: Partial<ManagedWiringItem> = {}): ManagedWiringItem {
  return { id, label, state, detail: `${label} detail`, ...extra };
}

function report(request: ManagedWiringRequest, items: ManagedWiringItem[], extra: Partial<ManagedWiringReport> = {}): ManagedWiringReport {
  return {
    action: request.action,
    dryRun: request.dryRun ?? false,
    items,
    probe: "fresh environment",
    restartNeeded: false,
    systemTemp: request.systemTemp ?? false,
    ...extra,
  };
}

const requests = () =>
  query.mock.calls.map(([q]) => (q as { ManagedWiring: { request: ManagedWiringRequest } }).ManagedWiring.request);

const byTestId = <T extends HTMLElement>(id: string) => document.querySelector<T>(`[data-testid="${id}"]`);

/** Mount the card and wait until its first check has finished. */
async function mount() {
  dispose = render(() => createComponent(ManagedToolWiring, {}), document.body);
  await vi.waitFor(() => expect(byTestId<HTMLButtonElement>("managed-wiring-repair")?.disabled).toBe(false));
}

/** A store that answers status as missing, and repair or remove as done. */
function answer(restartNeeded = false) {
  query.mockImplementation(async (q: Query) => {
    const request = (q as { ManagedWiring: { request: ManagedWiringRequest } }).ManagedWiring.request;
    if (request.action === "status") {
      return {
        ManagedWiring: report(request, [
          wiringItem("user-env", "Tool cache folders for all programs", "missing", { fix: "run repair" }),
          wiringItem("claude-hook", "Claude Code session hook", "ok"),
        ]),
      };
    }
    const after = request.action === "remove" ? "off" : "ok";
    return {
      ManagedWiring: report(
        request,
        [
          wiringItem("user-env", "Tool cache folders for all programs", after, { previous: "missing", changed: true }),
          wiringItem("claude-hook", "Claude Code session hook", "ok", { previous: "ok" }),
        ],
        { restartNeeded: restartNeeded && !request.dryRun },
      ),
    };
  });
}

beforeEach(() => {
  query.mockReset();
});

describe("Tool wiring card", () => {
  it("checks the wiring on open and again on Check again", async () => {
    answer();
    await mount();
    const row = byTestId("managed-wiring-item-user-env")!;
    expect(row.textContent).toContain("Missing");
    expect(row.textContent).toContain("run repair");
    expect(requests()).toEqual([{ action: "status" }]);

    byTestId<HTMLButtonElement>("managed-wiring-check")!.click();
    await vi.waitFor(() => expect(requests()).toHaveLength(2));
    expect(requests()[1]).toEqual({ action: "status" });
  });

  it("previews a repair and applies it only after confirmation", async () => {
    answer(true);
    await mount();
    byTestId<HTMLButtonElement>("managed-wiring-repair")!.click();

    await vi.waitFor(() => expect(byTestId("managed-wiring-preview")).not.toBeNull());
    expect(requests()[1]).toEqual({ action: "repair", dryRun: true, systemTemp: false });
    const preview = byTestId("managed-wiring-preview")!;
    expect(preview.textContent).toContain("Tool cache folders for all programs");
    expect(preview.textContent).toContain("Missing → OK");
    expect(preview.textContent).not.toContain("Claude Code session hook");

    byTestId<HTMLButtonElement>("managed-wiring-apply")!.click();
    await vi.waitFor(() => expect(requests()).toHaveLength(3));
    expect(requests()[2]).toEqual({ action: "repair", dryRun: false, systemTemp: false });
    await vi.waitFor(() => expect(document.body.textContent).toContain("Tool wiring repaired."));
    expect(byTestId("managed-wiring-preview")).toBeNull();
    expect(byTestId("managed-wiring-restart")!.textContent).toContain("restart");
  });

  it("removes all wiring only after confirmation, and cancel writes nothing", async () => {
    answer();
    await mount();

    byTestId<HTMLButtonElement>("managed-wiring-remove")!.click();
    await vi.waitFor(() => expect(byTestId("managed-wiring-preview")).not.toBeNull());
    byTestId<HTMLButtonElement>("managed-wiring-cancel")!.click();
    expect(byTestId("managed-wiring-preview")).toBeNull();
    expect(requests().filter((r) => !r.dryRun && r.action !== "status")).toEqual([]);

    byTestId<HTMLButtonElement>("managed-wiring-remove")!.click();
    await vi.waitFor(() => expect(byTestId("managed-wiring-preview")).not.toBeNull());
    expect(requests().at(-1)).toEqual({ action: "remove", dryRun: true });
    expect(byTestId("managed-wiring-apply")!.textContent).toContain("Remove");
    byTestId<HTMLButtonElement>("managed-wiring-apply")!.click();
    await vi.waitFor(() => expect(requests().at(-1)).toEqual({ action: "remove", dryRun: false }));
    await vi.waitFor(() => expect(document.body.textContent).toContain("Tool wiring removed."));
  });

  it("asks for the system-wide temp folder separately and warns about it", async () => {
    answer();
    await mount();
    const box = byTestId<HTMLInputElement>("managed-wiring-system-temp")!;
    expect(box.checked).toBe(false);
    expect(document.body.textContent).not.toContain("cannot write temp files");

    box.click();
    expect(document.body.textContent).toContain("cannot write temp files");
    byTestId<HTMLButtonElement>("managed-wiring-repair")!.click();
    await vi.waitFor(() => expect(requests().at(-1)).toEqual({ action: "repair", dryRun: true, systemTemp: true }));
  });

  it("keeps the saved system-temp choice when repairing after a failed check", async () => {
    query.mockImplementation(async (q: Query) => {
      const request = (q as { ManagedWiring: { request: ManagedWiringRequest } }).ManagedWiring.request;
      if (request.action === "status") throw new Error("no access to the user environment");
      return {
        ManagedWiring: report(request, [
          wiringItem("user-env", "Tool cache folders for all programs", "ok", { previous: "missing", changed: true }),
        ], { systemTemp: true }),
      };
    });
    await mount();
    byTestId<HTMLButtonElement>("managed-wiring-repair")!.click();
    await vi.waitFor(() => expect(byTestId("managed-wiring-preview")).not.toBeNull());
    expect(requests()[1]).toEqual({ action: "repair", dryRun: true });
    byTestId<HTMLButtonElement>("managed-wiring-apply")!.click();
    await vi.waitFor(() => expect(requests()).toHaveLength(3));
    expect(requests()[2]).toEqual({ action: "repair", dryRun: false });
  });

  it("shows why the wiring could not be checked", async () => {
    query.mockRejectedValue(new Error("no access to the user environment"));
    await mount();
    await vi.waitFor(() => expect(document.body.textContent).toContain("no access to the user environment"));
    expect(document.querySelector('[role="alert"]')).not.toBeNull();
  });
});
