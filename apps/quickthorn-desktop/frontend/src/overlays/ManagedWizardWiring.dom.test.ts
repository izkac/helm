/** @vitest-environment jsdom */
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, it, vi } from "vitest";
import type { Query } from "../generated/api";
import { ManagedFoldersSettings } from "./ManagedFoldersSettings";

const { query, pickFolder, execute, dispatch } = vi.hoisted(() => ({
  query: vi.fn(),
  pickFolder: vi.fn(),
  execute: vi.fn(),
  dispatch: vi.fn(),
}));
vi.mock("../api", () => ({ query, pickFolder }));
vi.mock("../coreCommandGateway", () => ({ execute, dispatch }));

let dispose: (() => void) | undefined;

afterEach(() => {
  dispose?.();
  query.mockReset();
});
function mount(fail = false) {
  query.mockImplementation(async (q: Query) => {
    if (typeof q === "object" && "ManagedWiring" in q) {
      if (fail) throw Error("Cannot inspect old integrations");
      return {
        ManagedWiring: {
          items: [
            {
              id: "shell-hook:bash",
              state: "ok",
              detail: "Bash",
              label: "Shell hook",
            },
          ],
        },
      };
    }
    return {
      DeveloperStorage: {
        enabled: true,
        drives: [],
        items: [],
        notes: [],
        health: "Monitoring only",
      },
    };
  });
  dispose = render(
    () =>
      createComponent(ManagedFoldersSettings, {
        snapshot: {
          kinds: [],
          values: [],
          tools: [],
          descriptions: [],
          schedule: { installed: true },
        },
        onReload: vi.fn(),
        trackWrite: (fn) => fn,
      }),
    document.body,
  );
}
function click(label: string) {
  const button = Array.from(document.querySelectorAll("button")).find(
    (b) => b.textContent === label,
  );
  expect(button).toBeTruthy();
  button!.click();
}
it("reviews exactly one previous hook without running broad repair", async () => {
  mount();
  click("Check old integrations");
  await vi.waitFor(() => click("Review removal"));
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain("Remove only shell-hook:bash"),
  );
  expect(query).toHaveBeenLastCalledWith({
    ManagedWiring: {
      request: { action: "remove", only: ["shell-hook:bash"], dryRun: true },
    },
  });
  click("Confirm");
  await vi.waitFor(() =>
    expect(query).toHaveBeenLastCalledWith({
      ManagedWiring: {
        request: { action: "remove", only: ["shell-hook:bash"] },
      },
    }),
  );
});
it("keeps monitoring usable when legacy detection fails", async () => {
  mount(true);
  click("Check old integrations");
  await vi.waitFor(() =>
    expect(document.body.textContent).toContain(
      "Cannot inspect old integrations",
    ),
  );
  expect(document.body.textContent).toContain("Monitoring only");
});
