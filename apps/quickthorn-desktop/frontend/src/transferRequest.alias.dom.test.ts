/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { TransferRequests } from "./transferRequest";
import { TransferRequestDialog } from "./keys/TransferRequestDialog";
import { CoreError } from "./coreError";
import { pickerDestination } from "./overlays/pickerTransfer";
import type { Command, Query, QueryResult, ResolvedAliasPath } from "./generated/api";
const alias: ResolvedAliasPath = { text: "@Archive", alias: "Archive", favorite_id: "archive", label: "Saved archive", rest: "", target: { kind: "local", segments: [{ kind: "native", encoding: "unix_bytes", hex: "61ff" }] }, display: "/a�", bare: true, directory_intent: false, store_revision: "7" };
let dispose: (() => void) | undefined;
let pendingRefusals: (() => void)[] = [];
async function settle() { for (let n = 0; n < 30; n++) await Promise.resolve(); }
afterEach(async () => { pendingRefusals.forEach(refuse => refuse()); pendingRefusals = []; await settle(); dispose?.(); dispose = undefined; document.body.replaceChildren(); });
function fixture(resolution = alias) {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; };
  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (typeof q === "string") throw Error(q);
    if ("PrepareTransfer" in q) return { TransferDraft: { capture: 1, operation: "Copy", count: 1, destination: "/out", origin: { kind: "pane", pane: "left" } } };
    if ("ValidateTransfer" in q) return { TransferValidation: { capture: 1, destination: q.ValidateTransfer.destination, alias: q.ValidateTransfer.destination === resolution.text ? resolution : undefined, interpretation: "Directory", resolved_destination: resolution.display } };
    if ("FolderSearch" in q) return { FolderSearch: { ...q.FolderSearch.query, mode: "destination", rows: [], total: 0, more: false, revision: "q", store_revision: "7", path_input: true,
      entry: { kind: "alias", outcome: { kind: "error", error: { kind: "unknown_alias", text: "@Ar", entered_name: "Ar", suggestions: [], literal_hint: "./@Ar" } }, completions: { rows: [{ alias: "Archive", favorite_id: "archive", label: "Saved archive", display: "/archive", insert_text: "@Archive/" }], more: false, store_revision: "7" } }, quick_keys: [] } } as QueryResult;
    if ("ReleaseTransfer" in q) return { TransferReleased: q.ReleaseTransfer };
    throw Error(JSON.stringify(q));
  });
  const send = vi.fn(async (_command: Command): Promise<QueryResult | null> => null);
  const requests = new TransferRequests(read => read(), query, send);
  return { requests, query, send };
}

async function pendingNativeConfirmation() {
  const old = { ...alias, text: "@Archive/n\ufffd/", bare: false, directory_intent: true };
  const current = { ...old, store_revision: "8", display: "/b/n\ufffd", target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix_bytes" as const, hex: "62ff" }] } };
  const { requests, query, send } = fixture(old);
  const read = query.getMockImplementation()!;
  let changed = false, reject!: (error: unknown) => void;
  query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (changed && typeof q === "object" && "ValidateTransfer" in q) {
      expect(q.ValidateTransfer).toEqual({ capture: 1, destination: old.text, alias_expectation: { text: current.text, store_revision: current.store_revision, target: current.target, bare: false, directory_intent: true } });
      return { TransferValidation: { capture: 1, destination: old.text, alias: current, interpretation: "Directory", resolved_destination: current.display } };
    }
    return read(q);
  });
  send.mockImplementationOnce(() => new Promise<never>((_, refused) => { reject = refused; }));
  send.mockResolvedValueOnce({ TransferConfirmation: { validation: { capture: 1, destination: old.text, alias: current, interpretation: "Directory" }, job: 42 } });
  await requests.open("Copy"); await settle(); requests.edit(old.text); await settle();
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TransferRequestDialog, { requests }), host); await settle();
  const input = host.querySelector("input")!;
  expect(document.activeElement).toBe(input);
  document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); await settle();
  // Model native disable -> blur; jsdom's blur() also needs a focusable input.
  if (document.activeElement instanceof HTMLInputElement && document.activeElement.disabled) {
    const focused = document.activeElement; focused.disabled = false; focused.blur(); focused.disabled = true;
  }
  expect(send).toHaveBeenCalledTimes(1);
  expect(send.mock.calls[0]![0]).toEqual({ ConfirmTransfer: { capture: 1, destination: old.text, interpretation: "Directory", alias_expectation: { text: old.text, store_revision: old.store_revision, target: old.target, bare: false, directory_intent: true } } });
  const refuse = () => {
    changed = true;
    reject(new CoreError({ kind: { AliasPath: { error: { kind: "stale_resolution", text: old.text, expected_revision: old.store_revision, current_revision: current.store_revision, current: { kind: "resolved", resolution: current } } } }, reason: "changed" }));
  };
  pendingRefusals.push(refuse);
  return { requests, query, send, input, old, current, refuse };
}

it("keeps keyboard focus after native stale refusal so the actual active element confirms B once", async () => {
  const { requests, query, send, input, old, current, refuse } = await pendingNativeConfirmation();
  expect(input.readOnly).toBe(true);
  const tab = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
  document.activeElement!.dispatchEvent(tab); expect(tab.defaultPrevented).toBe(false);
  for (const key of ["x", "ArrowDown", "Enter", "F5"]) {
    const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
    document.activeElement!.dispatchEvent(event); expect(event.defaultPrevented).toBe(true);
  }
  const altGr = new KeyboardEvent("keydown", { key: "@", ctrlKey: true, altKey: true, bubbles: true, cancelable: true });
  document.activeElement!.dispatchEvent(altGr); expect(altGr.defaultPrevented).toBe(true);
  await settle(); expect(input.value).toBe(old.text);
  expect(send).toHaveBeenCalledTimes(1);
  refuse(); await settle();
  expect(input.disabled).toBe(false); expect(input.readOnly).toBe(false); expect(input.value).toBe(old.text);
  expect(document.querySelector("#transfer-request-alias")?.textContent).toContain(current.display);
  expect(requests.state()?.validation?.alias).toEqual(current);
  expect(requests.state()?.accepted).toBe(false); expect(send).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(input);
  document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true })); await settle();
  expect(send).toHaveBeenCalledTimes(2);
  expect(send.mock.calls[1]![0]).toEqual({ ConfirmTransfer: { capture: 1, destination: old.text, interpretation: "Directory", alias_expectation: { text: current.text, store_revision: current.store_revision, target: current.target, bare: false, directory_intent: true } } });
  expect(requests.state()?.accepted).toBe(true);
  expect(query.mock.calls.filter(([q]) => typeof q === "object" && "PrepareTransfer" in q)).toHaveLength(1);
});

it.each(["moved", "closed", "disposed"])("does not steal focus after a pending transfer was %s", async boundary => {
  const { send, refuse } = await pendingNativeConfirmation();
  const other = boundary === "moved" ? document.querySelector<HTMLButtonElement>(".transfer-request button")!
    : document.body.appendChild(document.createElement("button"));
  if (boundary === "closed") {
    const dialog = document.querySelector<HTMLDialogElement>("dialog")!, cancel = dialog.querySelector("button")!;
    const tab = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    document.activeElement!.dispatchEvent(tab); expect(tab.defaultPrevented).toBe(false);
    cancel.focus(); // Model native Tab navigation, absent in jsdom.
    const event = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }); cancel.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(false);
    cancel.click(); dialog.dispatchEvent(new Event("close")); // Model native button activation and dialog close.
  }
  if (boundary === "disposed") { dispose?.(); dispose = undefined; }
  other.focus(); expect(document.activeElement).toBe(other);
  refuse(); await settle();
  expect(document.activeElement).toBe(other); expect(send).toHaveBeenCalledTimes(1);
});

it("renders the core typed alias destination beside its directory interpretation", async () => {
  const { requests } = fixture(); await requests.open("Copy"); await settle(); requests.edit(alias.text); await settle();
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TransferRequestDialog, { requests }), host); await settle();
  expect(host.textContent).toContain(alias.display); expect(host.textContent).toContain(alias.label);
  expect(host.textContent).toContain("Directory: items keep their original names.");
  expect(host.querySelector("input")!.value).toBe(alias.text);
});
it("offers core alias-name insertion instead of favorite or child completion", async () => {
  const { requests, query } = fixture(); await requests.open("Copy"); await settle(); requests.edit("@Ar"); await settle();
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(TransferRequestDialog, { requests }), host); await settle();
  const input = host.querySelector("input")!;
  expect(host.textContent).toContain("Saved archive");
  input.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true })); await settle();
  expect(requests.state()?.destination).toBe("@Archive/");
  expect(query.mock.calls.some(([q]) => typeof q === "object" && "FolderCompletion" in q)).toBe(false);
});
it("confirms raw text with the displayed native identity and refreshes stale results for a second deliberate confirmation", async () => {
  const { requests, send } = fixture(); await requests.open("Copy"); await settle(); requests.edit(alias.text); await settle();
  send.mockRejectedValueOnce(new CoreError({ kind: { AliasPath: { error: { kind: "stale_resolution", text: alias.text, expected_revision: "7", current_revision: "8", current: { kind: "resolved", resolution: { ...alias, store_revision: "8" } } } } }, reason: "changed" }));
  await requests.confirm(); await settle();
  expect(send.mock.calls).toHaveLength(1);
  expect(send.mock.calls[0]![0]).toEqual({ ConfirmTransfer: { capture: 1, destination: alias.text, interpretation: "Directory", alias_expectation: { text: alias.text, store_revision: alias.store_revision, target: alias.target, bare: alias.bare, directory_intent: alias.directory_intent } } });
  expect(requests.state()?.accepted).toBe(false); expect(requests.state()?.destination).toBe(alias.text);
  expect(requests.state()?.error).toContain("destination changed");
  await requests.confirm(); expect(send.mock.calls).toHaveLength(2);
});
it("refreshes a stale native child with the exact current typed identity before the next deliberate confirm", async () => {
  const old = { ...alias, text: "@Archive/n�/", bare: false, directory_intent: true };
  const { requests, query, send } = fixture(old);
  const current = { ...old, store_revision: "8", target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix_bytes" as const, hex: "6eff" }] } };
  await requests.open("Copy"); await settle(); requests.edit(old.text); await settle();
  query.mockImplementation(async (q: Query): Promise<QueryResult> => {
    if (typeof q === "object" && "ValidateTransfer" in q) {
      expect(q.ValidateTransfer.alias_expectation).toEqual({ text: current.text, store_revision: current.store_revision, target: current.target, bare: current.bare, directory_intent: current.directory_intent });
      return { TransferValidation: { capture: 1, destination: q.ValidateTransfer.destination, alias: current, interpretation: "Directory", resolved_destination: current.display } };
    }
    throw Error(JSON.stringify(q));
  });
  // Same raw draft, newly resolved native target; display-equivalent spelling is not authority.
  send.mockRejectedValueOnce(new CoreError({ kind: { AliasPath: { error: { kind: "stale_resolution", text: old.text, expected_revision: "7", current_revision: "8", current: { kind: "resolved", resolution: current } } } }, reason: "changed" }));
  send.mockResolvedValueOnce({ TransferConfirmation: { validation: { capture: 1, destination: old.text, alias: current, interpretation: "Directory" }, job: 42 } });
  await requests.confirm(); await settle();
  expect(requests.state()?.validation?.alias).toEqual(current);
  expect(requests.state()?.accepted).toBe(false);
  expect(send).toHaveBeenCalledTimes(1);
  await requests.confirm();
  expect(send.mock.calls[1]![0]).toEqual({ ConfirmTransfer: { capture: 1, destination: old.text, interpretation: "Directory", alias_expectation: { text: current.text, store_revision: "8", target: current.target, bare: false, directory_intent: true } } });
  expect(requests.state()?.accepted).toBe(true);
  expect(query.mock.calls.filter(([q]) => typeof q === "object" && "PrepareTransfer" in q)).toHaveLength(1);
});
it("carries the picker-displayed native identity into validation without replacing raw alias text", async () => {
  const { requests, query } = fixture();
  const native = { ...alias, text: "@Archive/n�/", bare: false, directory_intent: true };
  await requests.openRecorded(async () => ({ TransferDraft: { capture: 9, operation: "Copy", count: 1, destination: native.text, origin: { kind: "pane", pane: "right" } } }), () => true, { cancelled: vi.fn(), accepted: vi.fn() }, () => native);
  await settle();
  expect(query.mock.calls.find(([q]) => typeof q === "object" && "ValidateTransfer" in q)?.[0]).toEqual({ ValidateTransfer: { capture: 9, destination: native.text, alias_expectation: { text: native.text, store_revision: native.store_revision, target: native.target, bare: native.bare, directory_intent: native.directory_intent } } });
});
it("prefills a native picker alias using its raw text despite an uneditable display path", async () => {
  const query = vi.fn(async (): Promise<QueryResult> => ({ TransferDestination: { generation: 4, destination: { target: alias.target, display: alias.display, availability: { kind: "not_representable" } } } }));
  await expect(pickerDestination(query, { kind: "target", source: "all", target: alias.target }, 4, alias)).resolves.toBe(alias.text);
});
