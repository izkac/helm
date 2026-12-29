/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

import type { Command, MultiRenamePreset, Query, QueryResult } from "../generated/api";

vi.mock("../api", () => ({ query: vi.fn() }));
vi.mock("../coreCommandGateway", () => ({ dispatch: vi.fn() }));

const { MultiRenameOverlay } = await import("./MultiRenameOverlay");
const { createMultiRenameController } = await import("./multirename");

let dispose: (() => void) | undefined;
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
});
afterEach(() => { dispose?.(); document.body.replaceChildren(); });

async function settle() {
  for (let count = 0; count < 20; count++) await Promise.resolve();
}

function executed(commands: Command[], id: string) {
  for (const command of commands) {
    if (typeof command === "object" && "Execute" in command && command.Execute.id === id) {
      return command.Execute;
    }
  }
}

async function mount(answer?: (query: Query, commands: Command[]) => QueryResult | undefined, previousJob?: number) {
  const commands: Command[] = [];
  const controller = createMultiRenameController({
    query: async (q): Promise<QueryResult> =>
      answer?.(q, commands) ?? (q === "Jobs"
        ? { Jobs: [] }
        : {
            MultiRenamePreview: {
              rows: Array.from({ length: 12 }, (_, i) => ({
                source: `file${i}.txt`,
                destination: `file${i}_${i + 1}.txt`,
                status: "ok" as const,
              })),
              apply_job_id: null,
              undo_slot_armed: false,
              apply_job_completed: false,
            },
          }),
    dispatch: async (c) => {
      commands.push(c);
      return null;
    },
    undo: () => previousJob && !executed(commands, "file.undo") ?
      { state: "Ready", source_job_id: previousJob, operation_label: "multi-rename", disabled_reason: null } :
      { state: "Empty", source_job_id: null, operation_label: null, disabled_reason: null },
    refreshUndo: async () => ({ state: "Empty", source_job_id: null, operation_label: null, disabled_reason: null }),
  });
  await controller.preview();
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(
    () => createComponent(MultiRenameOverlay, {
      onClose: vi.fn(),
      undo: () => undefined,
      refreshUndo: async () => ({ state: "Empty", source_job_id: null, operation_label: null, disabled_reason: null }),
      controller,
    }),
    host,
  );
  await settle();
  return { host, commands };
}

it("UX-11 previews every row in an Old name | New name | Status table", async () => {
  const { host } = await mount();
  const table = host.querySelector('[data-testid="multi-rename-rows"]')!;
  expect(table.tagName).toBe("TABLE");
  expect([...table.querySelectorAll("th")].map(th => th.textContent)).toEqual(["Old name", "New name", "Status"]);
  expect(table.querySelectorAll("tbody tr")).toHaveLength(12);
  const first = host.querySelector('[data-testid="multi-rename-row-0"]')!;
  expect([...first.querySelectorAll("td")].map(td => td.textContent)).toEqual(["file0.txt", "file0_1.txt", "Ready"]);
});

it("UX-11 a token pill inserts at the mask caret and re-previews with the mask", async () => {
  const { host, commands } = await mount();
  const mask = host.querySelector<HTMLInputElement>('[data-testid="multi-rename-mask"]')!;
  mask.value = "[N].[E]";
  mask.dispatchEvent(new InputEvent("input", { bubbles: true }));
  await settle();
  mask.setSelectionRange(3, 3);
  host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-token-C"]')!.click();
  await settle();

  expect(mask.value).toBe("[N][C].[E]");
  const last = commands.at(-1) as { Execute: { id: string; args: Record<string, unknown> } };
  expect(last.Execute.id).toBe("file.multi_rename.preview");
  expect(last.Execute.args.mask).toBe("[N][C].[E]");
});

it("UX-11 the Regex toggle sends regex search", async () => {
  const { host, commands } = await mount();
  const toggle = host.querySelector<HTMLInputElement>('[data-testid="multi-rename-regex"]')!;
  toggle.click();
  await settle();
  const last = commands.at(-1) as { Execute: { args: Record<string, unknown> } };
  expect(last.Execute.args.regex).toBe(true);
});

it("loads saved rules and inserts a metadata token at the caret", async () => {
  const savedRules = {
    mask: "[P]_[N].[E]", search: "draft", replace: "final", regex: true,
    counter_start: 4, counter_step: 2, counter_width: 3, case: "lower",
  } as const;
  const { host, commands } = await mount((q) => q === "MultiRenamePresets"
    ? { MultiRenamePresets: { presets: [{ name: "photos", rules: savedRules }] } }
    : undefined);
  const select = host.querySelector<HTMLSelectElement>('[data-testid="multi-rename-presets"]');
  expect(select?.options[1]?.text).toBe("photos");
  select!.value = "photos";
  select!.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(commands).toContainEqual({ Execute: {
    id: "file.multi_rename.preset_load", args: { name: "photos" },
  } });

  const mask = host.querySelector<HTMLInputElement>('[data-testid="multi-rename-mask"]')!;
  expect(mask.value).toBe(savedRules.mask);
  expect(host.querySelector<HTMLInputElement>('[data-testid="multi-rename-regex"]')?.checked).toBe(true);
  mask.setSelectionRange(3, 3);
  host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-more-tokens"]')!.click();
  host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-token-YMD"]')!.click();
  await settle();
  expect(mask.value).toBe("[P][YMD]_[N].[E]");
  expect(mask.selectionStart).toBe(8);
});

it("blocks Apply while metadata or a failed editor import needs attention", async () => {
  const response = {
    rows: [{ source: "photo.jpg", destination: "trip.jpg", status: "ok" as const,
      note: "No image metadata is available" }],
    apply_job_id: null, undo_slot_armed: false, apply_job_completed: false,
    metadata_pending: true, editor_ready: false, editor_import_failed: false,
    explicit_names: null as string[] | null,
  };
  const { host, commands } = await mount((q, seen) => {
    if (q !== "MultiRenamePreview") return undefined;
    if (executed(seen, "file.multi_rename.edit_names_begin")) {
      response.editor_ready = true;
    }
    if (executed(seen, "file.multi_rename.edit_names_import")) {
      response.editor_import_failed = true;
    }
    return { MultiRenamePreview: { ...response } };
  });
  const apply = host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-apply"]')!;
  expect(apply.disabled).toBe(true);
  response.metadata_pending = false;
  await vi.waitFor(() => expect(apply.disabled).toBe(false));
  expect(host.textContent).toContain("No image metadata is available");
  host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-edit-names"]')!.click();
  await settle();
  host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-reload-names"]')!.click();
  await settle();
  expect(commands).toContainEqual({ Execute: { id: "file.multi_rename.edit_names_import" } });
  expect(apply.disabled).toBe(true);
});

it("saves current rules under the typed name and removes a selected preset", async () => {
  const { host, commands } = await mount((q, seen) => {
    if (q !== "MultiRenamePresets") return undefined;
    const saved = executed(seen, "file.multi_rename.preset_save");
    const deleted = executed(seen, "file.multi_rename.preset_delete");
    const args = saved?.args as unknown as MultiRenamePreset | undefined;
    return { MultiRenamePresets: { presets: args && !deleted ? [args] : [] } };
  });
  const mask = host.querySelector<HTMLInputElement>('[data-testid="multi-rename-mask"]')!;
  mask.value = "[N]_[C].[E]";
  mask.dispatchEvent(new Event("input", { bubbles: true }));
  await settle();
  const name = host.querySelector<HTMLInputElement>('[data-testid="multi-rename-preset-name"]')!;
  name.value = "numbered";
  name.dispatchEvent(new Event("input", { bubbles: true }));
  host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-preset-save"]')!.click();
  await settle();
  expect(commands).toContainEqual({ Execute: {
    id: "file.multi_rename.preset_save",
    args: { name: "numbered", rules: { mask: "[N]_[C].[E]", search: "", replace: "",
      regex: false, counter_start: 1, counter_step: 1, counter_width: 1, case: "none" } },
  } });
  host.querySelector<HTMLButtonElement>(".mr-bar .mr-picker > button")!.click();
  const presets = host.querySelector<HTMLSelectElement>('[data-testid="multi-rename-presets"]')!;
  expect(presets.options[1]?.text).toBe("numbered");
  presets.value = "numbered";
  presets.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
  expect(presets.closest("[hidden]")).toBeNull();
  host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-preset-delete"]')!.click();
  await settle();
  expect(commands).toContainEqual({ Execute: {
    id: "file.multi_rename.preset_delete", args: { name: "numbered" },
  } });
  expect(presets.options).toHaveLength(1);
});

it("builds a folder/date series and swaps date tokens without replacing the name", async () => {
  const { host, commands } = await mount();
  const control = (id: string) => host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-' + id + '"]')!;
  const mask = host.querySelector<HTMLInputElement>("#multi-rename-mask")!;
  expect(document.activeElement).toBe(mask);
  for (const token of ["P", "YMD", "C"]) {
    const button = control("token-" + token);
    expect(button.closest("[hidden]")).toBeNull();
    button.click();
    await settle();
  }
  expect(mask.value).toBe("[P][YMD][C]");
  control("dates").click();
  control("date-iso").click();
  await settle();
  expect(mask.value).toBe("[P][Y]-[M]-[D][C]");
  expect(control("sample").textContent).toContain("1, 2, 3");
  expect(control("apply").textContent).toContain("12");
  control("reset").click();
  await settle();
  expect(mask.value).toBe("");
  expect(commands.at(-1)).toMatchObject({ Execute: { args: { mask: "" } } });
});

it("filters issues without changing the apply gate or the original index of an edit", async () => {
  const { host, commands } = await mount((q, sent) => q === "MultiRenamePreview" ? {
    MultiRenamePreview: { explicit_names: sent.length > 1 ? ["A", "fixed", "c"] : null, apply_job_id: null, apply_job_completed: false, undo_slot_armed: false, rows: [
      { source: "a", destination: "A", status: "ok" },
      sent.length > 1 ? { source: "b", destination: "fixed", status: "ok" } : { source: "b", destination: "B", status: "collision" },
      { source: "c", destination: "c", status: "unchanged" },
    ] },
  } : undefined);
  const control = (id: string) => host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-' + id + '"]')!;
  control("filter-changes").click();
  expect(host.querySelectorAll("tbody tr")).toHaveLength(1);
  expect(control("apply").disabled).toBe(true);
  control("filter-issues").click();
  control("edit-1").click();
  const input = host.querySelector<HTMLInputElement>("td input")!;
  input.value = "fixed";
  input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  await settle();
  expect(commands.at(-1)).toMatchObject({ Execute: {
    id: "file.multi_rename.preview", args: { explicit_names: ["A", "fixed", "c"] },
  } });
  expect(control("apply").disabled).toBe(false);
  control("filter-all").click();
  expect(control("after-1").textContent).toBe("fixed");
});

it("disables Rename for invalid digits, then restores matching controls on Reset", async () => {
  const { host } = await mount();
  const digits = host.querySelector<HTMLInputElement>("#multi-rename-counter-width")!;
  const apply = host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-apply"]')!;
  for (const invalid of ["", "2.5", "-1", "4097"]) {
    digits.value = invalid;
    digits.dispatchEvent(new Event("input", { bubbles: true }));
    expect(apply.disabled).toBe(true);
  }
  host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-reset"]')!.click();
  await settle();
  expect(digits.value).toBe("1");
  expect(apply.disabled).toBe(false);
});

it("removes old rows on rejected patterns and restores the table after correction", async () => {
  let rejected = false;
  const { host } = await mount(q => {
    if (rejected && q === "MultiRenamePreview") throw new Error("Invalid pattern");
    return undefined;
  });
  const mask = host.querySelector<HTMLInputElement>("#multi-rename-mask")!;
  for (const value of ["[bad]", "[N]"]) {
    rejected = value === "[bad]";
    mask.value = value;
    mask.dispatchEvent(new Event("input", { bubbles: true }));
    await settle();
    expect(host.querySelectorAll("tbody tr")).toHaveLength(rejected ? 0 : 12);
  }
});

it("keeps off-page issues in the Rename gate and Escape cancels an inline change", async () => {
  const { host, commands } = await mount(q => q === "MultiRenamePreview" ? {
    MultiRenamePreview: {
      apply_job_id: null, apply_job_completed: false, undo_slot_armed: false,
      rows: Array.from({ length: 101 }, (_, i) => ({
        source: "file" + i, destination: "FILE" + i, status: i === 100 ? "invalid" : "ok",
      })),
    },
  } : undefined);
  const control = (id: string) => host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-' + id + '"]')!;
  expect(host.querySelectorAll("tbody tr")).toHaveLength(100);
  expect(control("apply").disabled).toBe(true);
  control("filter-issues").click();
  expect(control("before-100").textContent).toBe("file100");
  control("edit-100").click();
  const input = host.querySelector<HTMLInputElement>("td input")!;
  input.value = "ignored";
  const escape = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  input.dispatchEvent(escape);
  await settle();
  expect(escape.defaultPrevented).toBe(true);
  expect(control("after-100").textContent).toBe("FILE100");
  expect(commands).toHaveLength(1);
});

it("starts the footer issue filter at the first page", async () => {
  const { host } = await mount(q => q === "MultiRenamePreview" ? {
    MultiRenamePreview: {
      apply_job_id: null, apply_job_completed: false, undo_slot_armed: false,
      rows: Array.from({ length: 101 }, (_, i) => ({
        source: "file" + i, destination: "same", status: "collision",
      })),
    },
  } : undefined);
  host.querySelector<HTMLButtonElement>(".mr-pages button:last-child")!.click();
  expect(host.querySelector("tbody tr")?.getAttribute("data-testid")).toBe("multi-rename-row-100");
  host.querySelector<HTMLButtonElement>(".mr-summary button")!.click();
  expect(host.querySelector("tbody tr")?.getAttribute("data-testid")).toBe("multi-rename-row-0");
});

it("shows when Undo is spent after reopening", async () => {
  const { host } = await mount((q, sent) => {
    if (q !== "MultiRenamePreview") return undefined;
    const last = sent.at(-1) as { Execute?: { args?: { explicit_names?: string[] } } };
    const names = last?.Execute?.args?.explicit_names;
    return { MultiRenamePreview: {
      apply_job_id: 7, apply_job_completed: true, undo_slot_armed: true,
      explicit_names: names ?? null,
      rows: [{ source: "a", destination: names?.[0] ?? "a", status: names ? "ok" : "unchanged" }],
    } };
  }, 7);
  const undo = host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-undo"]')!;
  expect(undo.disabled).toBe(false);
  undo.click();
  await settle();
  expect(undo.disabled).toBe(true);
  expect(host.querySelector(".mr-summary")?.textContent).toContain("already been used");
  host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-edit-0"]')!.click();
  const field = host.querySelector<HTMLInputElement>("td input")!;
  field.value = "changed";
  field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  await settle();
  expect(host.querySelector(".mr-summary")?.textContent).toContain("1 ready");
  host.querySelector<HTMLButtonElement>('[data-testid="multi-rename-clear-names"]')!.click();
  await settle();
  expect(host.querySelector(".mr-summary")?.textContent).toContain("No names would change");
});
