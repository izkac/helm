/** @vitest-environment jsdom */
import { expect, it, vi } from "vitest";
import { createComponent, createSignal } from "solid-js";
import { CoreError } from "./coreError";
import { TransferDetails } from "./queue/TransferDetails.tsx";
import { TransferSettingsGroup } from "./overlays/TransferSettingsGroup";
import { searchSettings } from "./overlays/settingsSearch";
import { updateSettings } from "./overlays/setting-controls";
import { parseSpeedLimit } from "./transferOptions";
import { render } from "solid-js/web";
import { TransferRequests } from "./transferRequest";
import { TransferRequestDialog } from "./keys/TransferRequestDialog";
import type { Command, JobInfo, Observation, SettingsSnapshot, TransferValidation } from "./generated/api";

vi.mock("./overlays/setting-controls", () => ({ updateSettings: vi.fn() }));

it("keeps an invalid filter in the dialog and submits the interpreted options once fixed", async () => {
  const commands: Command[] = [];
  let verifyAvailability: TransferValidation["verify"] = { Unavailable: { reason: "StagedReadbackUnsupported" } };
  const filter = { include: ["*.rs"], exclude_folders: ["target"] };
  const requests = new TransferRequests(read => read(), async query => {
    if (query === "Settings") return { Settings: { transfer: { verify: false } } } as never;
    if (typeof query !== "string" && "PrepareTransfer" in query) {
      return { TransferDraft: { capture: 1, count: 2, operation: "Copy", destination: "/out", origin: { kind: "pane", pane: "left" } } };
    }
    if (typeof query !== "string" && "ValidateTransfer" in query) {
      return { TransferValidation: {
        capture: 1, destination: "/out", interpretation: "Directory", verify: verifyAvailability, destination_remote: true,
        speed_limit_presets: { profile: "network", rates_bytes_per_sec: [512 * 1024, 1024 ** 2, 10 * 1024 ** 2, 50 * 1024 ** 2] },
      } };
    }
    if (typeof query !== "string" && "ParseTransferFilter" in query) {
      if (query.ParseTransferFilter.text.includes("bad")) throw new CoreError({
        kind: { InvalidTransferFilter: { index: 1, problem: "extra_separator" } },
        reason: "Filter has an extra separator |.",
      });
      return { TransferFilter: filter };
    }
    return { TransferReleased: { capture: 1 } };
  }, async command => {
    commands.push(command);
    return { TransferConfirmation: { validation: { capture: 1, destination: "/out", interpretation: "Directory" }, job: 1 } };
  });
  HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", ""); };
  HTMLDialogElement.prototype.close = function () { this.removeAttribute("open"); };
  const host = document.createElement("div");
  document.body.append(host);
  const flush = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
  await requests.open("Copy");
  const dispose = render(() => TransferRequestDialog({ requests }), host);
  const edit = (name: string, value: string) => {
    const input = host.querySelector<HTMLInputElement>(`input[aria-label="${name}"]`)!;
    input.value = value;
    input.dispatchEvent(new Event("input", { bubbles: true }));
  };
  try {
    await flush();
    const checkbox = host.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    expect(checkbox.disabled).toBe(true);
    expect(host.textContent).toContain("This destination cannot read a staged copy back.");
    verifyAvailability = "Available";
    requests.edit("/ready");
    requests.edit("/out");
    await flush();
    edit("Filter", "bad");
    await flush();
    await requests.confirm();
    expect(commands).toEqual([]);
    expect(host.textContent).toContain("extra separator");
    edit("Filter", "*.rs | target\\");
    const select = host.querySelector<HTMLSelectElement>('select[aria-label="Speed limit"]')!;
    expect(host.querySelector('[data-testid="transfer-speed-profile"]')?.textContent).toBe("Network transfer");
    expect(Array.from(select.options).map(option => option.textContent)).toEqual([
      "Off (no limit)", "512 KB/s", "1 MB/s", "10 MB/s", "50 MB/s", "Custom…",
    ]);
    select.value = "custom";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await flush();
    edit("Custom speed limit", "1K");
    await flush();
    await requests.confirm();
    expect(commands).toEqual([]);
    expect(host.textContent).toContain("64 KB/s");
    edit("Custom speed limit", "10M");
    host.querySelector<HTMLInputElement>('input[type="checkbox"]')!.click();
    await flush();
    expect(host.textContent).toContain("Exclude folders: target");
    expect(host.textContent).toContain("before filtering");
    expect(host.textContent).toContain("over the connection");
    await requests.confirm();
    expect(commands).toEqual([{ ConfirmTransfer: { capture: 1, destination: "/out", interpretation: "Directory",
      options: { filter, verify: true, speed_limit: 10 * 1024 ** 2 } } }]);
  } finally { dispose(); host.remove(); }
});

it("selects prepopulated machine speed presets, shows active global limit, and preserves custom rate when destination tier changes", async () => {
  const commands: Command[] = [];
  let presets = { profile: "nvme" as const, rates_bytes_per_sec: [10 * 1024 ** 2, 100 * 1024 ** 2, 1024 ** 3] };
  const requests = new TransferRequests(read => read(), async query => {
    if (query === "Settings") return { Settings: { transfer: { verify: false, speed_limit: 20 * 1024 ** 2 } } } as never;
    if (typeof query !== "string" && "PrepareTransfer" in query) {
      return { TransferDraft: { capture: 2, count: 1, operation: "Copy", destination: "S:\\dest", origin: { kind: "pane", pane: "left" } } };
    }
    if (typeof query !== "string" && "ValidateTransfer" in query) {
      return { TransferValidation: {
        capture: 2, destination: query.ValidateTransfer.destination, interpretation: "Directory",
        verify: "Available", destination_remote: false, speed_limit_presets: presets,
      } };
    }
    return { TransferReleased: { capture: 2 } };
  }, async command => {
    commands.push(command);
    return { TransferConfirmation: { validation: { capture: 2, destination: "S:\\dest", interpretation: "Directory" }, job: 2 } };
  });
  HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", ""); };
  HTMLDialogElement.prototype.close = function () { this.removeAttribute("open"); };
  const host = document.createElement("div");
  document.body.append(host);
  const flush = async () => { for (let i = 0; i < 12; i++) await Promise.resolve(); };
  await requests.open("Copy");
  const dispose = render(() => TransferRequestDialog({ requests }), host);
  try {
    await flush();
    expect(host.querySelector('[data-testid="transfer-speed-profile"]')?.textContent).toBe("NVMe drive");
    expect(host.textContent).toContain("Global limit: 20 MB/s");
    const select = host.querySelector<HTMLSelectElement>('select[aria-label="Speed limit"]')!;
    expect(host.querySelector('input[aria-label="Custom speed limit"]')).toBeNull();
    select.value = String(1024 ** 3);
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await flush();
    expect(host.textContent).toContain("Limited to 1 GB/s.");

    // Switching destination to a slower tier keeps the user's explicit 1 GB/s via Custom.
    presets = { profile: "removable" as never, rates_bytes_per_sec: [1024 ** 2, 10 * 1024 ** 2] };
    requests.edit("E:\\usb");
    await flush();
    expect(select.value).toBe("custom");
    const customInput = host.querySelector<HTMLInputElement>('input[aria-label="Custom speed limit"]')!;
    expect(customInput.value).toBe("1G");

    // Switching back to a preset submits that exact preset rate.
    select.value = String(10 * 1024 ** 2);
    select.dispatchEvent(new Event("change", { bubbles: true }));
    await flush();
    expect(host.querySelector('input[aria-label="Custom speed limit"]')).toBeNull();
    await requests.confirm();
    expect(commands).toEqual([{ ConfirmTransfer: { capture: 2, destination: "E:\\usb", interpretation: "Directory",
      options: { speed_limit: 10 * 1024 ** 2 } } }]);
  } finally { dispose(); host.remove(); }
});

it("shows bounded Details facts, reports verify issues and waits for a new limit observation", async () => {
  const size = 800;
  const job: JobInfo = {
    id: 8, verb: "copy", state: "Running", generation: 1, failure_count: 1, skipped: 0,
    awaiting_resume: false, progress: { items_done: 2, items_total: 4, bytes_done: size, bytes_total: size * 4 },
    transfer: { filter: { exclude_folders: ["target"] } },
  };
  const [observation, setObservation] = createSignal<Observation>({
    generation: 1, phase: "Transferring", unit: "Bytes", total: { Known: size * 4 },
    route: { Transfer: { sources: { count: 4, representative: "/src/test" }, destination: "/out" } },
    timing: { elapsed: { KnownMs: 300 } },
    file_outcomes: { succeeded: 8, skipped: 9, failed: 1, pending: 3, split_known: true },
    current_item: { path: "/out/test", total: { Known: size }, transferred: { Known: size },
      verification: { bytes_read: size / 4, total_bytes: size } },
    transfer: { filter_counts: { files_excluded: 6, folders_pruned: 7, folders_not_created: 3 }, verified_files: 2, verify_failed_files: 1 },
    job_speed_limit: 2 * 1024 ** 2, effective_speed_limit: 2 * 1024 ** 2, waiting_for_speed_limit: true,
  });
  const errors = { total: 1, errors: [{ path: "/out/corrupt", reason: "Read-back mismatch", kind: "verify_mismatch" as const }] };
  let confirm!: () => void;
  const apply = vi.fn<(id: number, limit: number | null) => Promise<void>>()
    .mockImplementationOnce(() => new Promise(resolve => { confirm = resolve; }))
    .mockRejectedValueOnce(new Error("This transfer has already ended."));
  const noop = () => undefined;
  const host = document.createElement("div");
  document.body.append(host);
  const dispose = render(() => createComponent(TransferDetails, { job, get observation() { return observation(); },
    jobErrors: errors, onClose: noop, onAction: noop, onSetSpeedLimit: apply,
    onLoadFileOutcomes: noop, onNeedJobErrors: noop, onAcknowledgeIssues: noop }), host);
  try {
    expect(host.textContent).toContain("6 files excluded");
    expect(host.textContent).toContain("7 folders pruned");
    expect(host.textContent).toContain("2 files verified");
    expect(host.textContent).toContain("Waiting for speed limit");
    expect(host.querySelector('[role="progressbar"][aria-label="Verifying"]')?.getAttribute("aria-valuenow")).toBe("25");
    expect(host.querySelector("input")).toBeNull();
    host.querySelector<HTMLButtonElement>('[data-action="edit-limit"]')!.click();
    host.querySelector<HTMLButtonElement>('[data-action="review-issues"]')!.click();
    expect(host.textContent).toContain("/out/corrupt: Read-back mismatch (verify_mismatch)");
    const input = host.querySelector("input")!;
    const submit = (value: string) => {
      input.value = value;
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    };
    submit("off");
    expect(apply).toHaveBeenCalledWith(job.id, null);
    expect(host.textContent).toContain("Job speed limit · 2 MB/s");
    setObservation({ ...observation(), job_speed_limit: null, effective_speed_limit: null });
    confirm();
    await vi.waitFor(() => expect(input.disabled).toBe(false));
    expect(host.textContent).toContain("Job speed limit · No limit");
    submit("4M");
    await vi.waitFor(() => expect(host.textContent).toContain("This transfer has already ended."));
    expect(host.textContent).toContain("Job speed limit · No limit");
  } finally { dispose(); host.remove(); }
});

it("searches both transfer settings and resets them through typed settings updates", async () => {
  const ids = ["transfer.verify", "transfer.speed_limit"];
  for (const term of ["check", "bandwidth", "throttle"]) {
    expect(searchSettings(term).map(entry => entry.id)).toEqual(expect.arrayContaining(ids));
  }
  expect(searchSettings(ids[0]!)[0]?.label).toBe("Verify copies");
  expect(searchSettings(ids[1]!)[0]?.label).toBe("Speed limit for all transfers");
  const save = vi.mocked(updateSettings);
  save.mockResolvedValueOnce({ transfer: { verify: false, speed_limit: 2 ** 20 } } as SettingsSnapshot)
    .mockResolvedValueOnce({ transfer: { verify: false } } as SettingsSnapshot);
  const host = document.createElement("div");
  document.body.append(host);
  const dispose = render(() => createComponent(TransferSettingsGroup, { initial: { verify: true, speed_limit: 2 ** 20 } }), host);
  try {
    const checkbox = host.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    expect(checkbox.checked).toBe(true);
    const resetVerify = host.querySelector<HTMLButtonElement>('[aria-label="Reset Verify copies to default"]')!;
    const resetLimit = host.querySelector<HTMLButtonElement>('[aria-label="Reset Speed limit for all transfers to default"]')!;
    expect(resetVerify.disabled).toBe(false);
    expect(resetLimit.disabled).toBe(false);
    resetVerify.click();
    await vi.waitFor(() => expect(checkbox.checked).toBe(false));
    expect(save).toHaveBeenLastCalledWith({ transfer: { verify: false } });
    expect(resetVerify.disabled).toBe(true);
    resetLimit.click();
    await vi.waitFor(() => expect(host.textContent).toContain("Current limit · No limit"));
    expect(save).toHaveBeenLastCalledWith({ transfer: { speed_limit: null } });
    expect(resetLimit.disabled).toBe(true);
  } finally { dispose(); host.remove(); }
});

it("accepts whole bytes and binary K, M and G suffixes across the allowed range", () => {
  expect(parseSpeedLimit("64k")).toEqual({ value: 64 * 1024 });
  expect(parseSpeedLimit(" 1M ")).toEqual({ value: 1024 ** 2 });
  expect(parseSpeedLimit("100G")).toEqual({ value: 100 * 1024 ** 3 });
  expect(parseSpeedLimit("20 MB/s")).toEqual({ value: 20 * 1024 ** 2 });
  expect(parseSpeedLimit("512 KiB/s")).toEqual({ value: 512 * 1024 });
  expect(parseSpeedLimit("65537")).toEqual({ value: 65_537 });
  expect(parseSpeedLimit("OFF")).toEqual({ value: null });
  expect(parseSpeedLimit("101G")).toHaveProperty("error");
  expect(parseSpeedLimit("1.2M")).toHaveProperty("error");
});

it("review6_ submits no Verify choice unless the user changed the checkbox", async () => {
  const run = async (choose: (requests: TransferRequests) => void, laterUnavailable = false) => {
    let verify: TransferValidation["verify"] = "Available";
    const commands: Command[] = [];
    const requests = new TransferRequests(read => read(), async query => {
      if (query === "Settings") return { Settings: { transfer: { verify: true } } } as never;
      if (typeof query !== "string" && "PrepareTransfer" in query) {
        return { TransferDraft: { capture: 1, count: 1, operation: "Copy", destination: "/out", origin: { kind: "pane", pane: "left" } } };
      }
      if (typeof query !== "string" && "ValidateTransfer" in query) {
        return { TransferValidation: { capture: 1, destination: "/out", interpretation: "Directory", verify, destination_remote: false } };
      }
      return { TransferReleased: { capture: 1 } };
    }, async command => {
      commands.push(command);
      return { TransferConfirmation: { validation: { capture: 1, destination: "/out", interpretation: "Directory" }, job: 1 } };
    });
    await requests.open("Copy");
    for (let i = 0; i < 12; i++) await Promise.resolve();
    expect(requests.state()?.verify).toBe(true);
    choose(requests);
    if (laterUnavailable) {
      verify = { Unavailable: { reason: "StagedReadbackUnsupported" } };
      requests.edit("/archive");
      requests.edit("/out");
      for (let i = 0; i < 12; i++) await Promise.resolve();
    }
    await requests.confirm();
    const confirm = commands[0] as Extract<Command, { ConfirmTransfer: unknown }>;
    return confirm.ConfirmTransfer.options?.verify;
  };
  expect(await run(() => {})).toBeUndefined();
  expect(await run(requests => requests.setVerify(false))).toBe(false);
  expect(await run(requests => { requests.setVerify(false); requests.setVerify(true); })).toBe(true);
  // A destination that cannot verify: an untouched box copies unverified (it showed
  // Verify unavailable), while a box the user ticked stays on and core refuses it.
  expect(await run(() => {}, true)).toBe(false);
  expect(await run(requests => { requests.setVerify(false); requests.setVerify(true); }, true)).toBe(true);
});

it("review6_ keeps the limit refusal and the confirmed rate after the job finishes", async () => {
  const running: JobInfo = {
    id: 9, verb: "copy", state: "Running", generation: 1, failure_count: 0, skipped: 0,
    awaiting_resume: false, progress: { items_done: 0, items_total: 1, bytes_done: 0, bytes_total: 10 },
    transfer: {},
  };
  const observed: Observation = {
    generation: 1, phase: "Transferring", unit: "Bytes", total: { Known: 10 },
    route: { Transfer: { sources: { count: 1, representative: "/src/a" }, destination: "/out" } },
    timing: { elapsed: { KnownMs: 10 } },
    file_outcomes: { succeeded: 0, skipped: 0, failed: 0, pending: 1, split_known: true },
    job_speed_limit: 1024 ** 2, global_speed_limit: null, effective_speed_limit: 1024 ** 2,
  };
  const [job, setJob] = createSignal(running);
  HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", ""); };
  HTMLDialogElement.prototype.close = function () { this.removeAttribute("open"); };
  const [observation, setObservation] = createSignal<Observation | undefined>(observed);
  let refuse!: (error: Error) => void;
  let confirm!: () => void;
  const apply = vi.fn<(id: number, limit: number | null) => Promise<void>>()
    .mockImplementationOnce(() => new Promise((_, reject) => { refuse = reject; }))
    .mockImplementationOnce(() => new Promise(resolve => { confirm = resolve; }));
  const noop = () => undefined;
  const host = document.createElement("div");
  document.body.append(host);
  const dispose = render(() => createComponent(TransferDetails, {
    get job() { return job(); }, get observation() { return observation(); },
    onClose: noop, onAction: noop, onSetSpeedLimit: apply,
    onLoadFileOutcomes: noop, onNeedJobErrors: noop, onAcknowledgeIssues: noop }), host);
  const submit = (value: string) => {
    const input = host.querySelector<HTMLInputElement>('input[aria-describedby="job-speed-limit-status"]')!;
    input.value = value;
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  };
  try {
    host.querySelector<HTMLButtonElement>('[data-action="edit-limit"]')!.click();
    // Refusal arrives after the terminal transition.
    submit("4M");
    setJob({ ...running, state: "Completed" });
    setObservation(undefined);
    refuse(new Error("This transfer has already ended."));
    await vi.waitFor(() => expect(host.textContent).toContain("This transfer has already ended."));
    expect(host.textContent).toContain("Job speed limit · 1 MB/s");

    // Confirmation lands, then the job finishes.
    setJob(running);
    setObservation(observed);
    submit("off");
    setObservation({ ...observed, job_speed_limit: null, effective_speed_limit: null });
    confirm();
    await vi.waitFor(() => expect(host.textContent).toContain("Job speed limit · No limit"));
    setJob({ ...running, state: "Completed" });
    setObservation(undefined);
    await Promise.resolve();
    expect(host.textContent).toContain("Job speed limit · No limit");

    // Switching Details to another finished job drops the first job's request state.
    setJob({ ...running, id: 10, verb: "delete", state: "Completed" });
    await Promise.resolve();
    expect(host.textContent).not.toContain("Job speed limit");
    expect(host.textContent).not.toContain("This transfer has already ended.");
  } finally { dispose(); host.remove(); }
});
