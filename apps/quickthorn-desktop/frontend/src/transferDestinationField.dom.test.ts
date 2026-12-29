/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it } from "vitest";
import type { FolderSearchArgs, FolderSearchWindow, QueryResult, TransferValidation } from "./generated/api";
import { deferred, destinationFixture, favorite, resolutionFor, settle, windowFor } from "./transferDestinationFixture";

let fixture: ReturnType<typeof destinationFixture>;
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
});
afterEach(() => { fixture?.dispose(); document.body.replaceChildren(); });
const list = () => fixture.host.querySelector('[role="listbox"]');
const highlighted = () => list()?.querySelector('[aria-selected="true"]') ?? null;

it("5.1 only edited nonempty text searches, delegates path classification to core, and never initially highlights", async () => {
  fixture = destinationFixture({ search: async args => ({ ...windowFor(args), path_input: args.text === "core path" }) });
  await fixture.open(); expect(list()).toBeNull();
  expect(fixture.query.mock.calls.some(([q]) => typeof q !== "string" && "FolderSearch" in q)).toBe(false);
  await fixture.edit("archive"); expect(list()?.textContent).toContain("Archive"); expect(highlighted()).toBeNull();
  await fixture.edit("core path"); expect(list()).toBeNull();
  await fixture.edit(""); expect(list()).toBeNull();
});

it("5.1 Down and highlighted Enter resolve and fill exact text without confirming, then ordinary Enter confirms", async () => {
  fixture = destinationFixture(); await fixture.open(); await fixture.edit("archive");
  fixture.key("ArrowDown"); expect(highlighted()).not.toBeNull();
  fixture.key("Enter"); await settle();
  expect(fixture.input().value).toBe(favorite().destination!.editable_text);
  expect(list()).toBeNull(); expect(document.activeElement).toBe(fixture.input()); expect(fixture.sent).not.toHaveBeenCalled();
  expect(fixture.host.textContent).toContain("Directory: items keep their original names.");
  fixture.key("Enter"); await settle();
  expect(fixture.sent).toHaveBeenCalledWith({ ConfirmTransfer: { capture: 1, destination: favorite().destination!.editable_text, interpretation: "Directory" } });
});

it("5.1 literal Enter never substitutes a visible favorite and keeps normal InvalidPath refusal", async () => {
  fixture = destinationFixture(); await fixture.open(); await fixture.edit("archive");
  expect(list()).not.toBeNull(); fixture.key("Enter"); await settle();
  expect(fixture.requests.state()?.destination).toBe("archive"); expect(fixture.sent).not.toHaveBeenCalled();
  expect(fixture.host.textContent).toContain("Enter a full path");
  expect(fixture.query.mock.calls.some(([q]) => typeof q !== "string" && "ResolveTransferDestination" in q)).toBe(false);
});

it("5.1 pointer choice fills only; unavailable rows explain their reason and cannot fill", async () => {
  fixture = destinationFixture({ search: async args => windowFor(args, [favorite("offline", { kind: "not_connected", connection_id: "server", label: "Server" }), favorite()]) });
  await fixture.open(); await fixture.edit("archive");
  const rows = list()!.querySelectorAll<HTMLElement>('[role="option"]');
  expect(rows[0]!.textContent).toMatch(/not connected.*open.*first/i);
  rows[0]!.click(); await settle(); expect(fixture.input().value).toBe("archive");
  fixture.key("ArrowDown"); fixture.key("Enter"); await settle(); expect(fixture.input().value).toBe("archive"); expect(fixture.sent).not.toHaveBeenCalled();
  rows[1]!.click(); await settle(); expect(fixture.input().value).toBe(favorite().destination!.editable_text);
  expect(document.activeElement).toBe(fixture.input()); expect(fixture.sent).not.toHaveBeenCalled();
});

it("5.1 Escape dismisses suggestions for this input before closing the dialog, including a late validation update", async () => {
  const check = deferred<TransferValidation>();
  fixture = destinationFixture({ validate: async (capture, text) => text === "archive" ? check.promise : { capture, destination: text, resolved_destination: text, interpretation: "Directory", refusal: null } });
  await fixture.open(); await fixture.edit("archive"); expect(list()).not.toBeNull();
  const searches = fixture.query.mock.calls.filter(([q]) => typeof q !== "string" && "FolderSearch" in q).length;
  fixture.key("Escape"); expect(list()).toBeNull(); expect(fixture.host.querySelector("dialog")!.open).toBe(true);
  check.resolve({ capture: 1, destination: "archive", resolved_destination: null, interpretation: null, refusal: "InvalidPath" }); await settle();
  expect(list()).toBeNull(); expect(fixture.query.mock.calls.filter(([q]) => typeof q !== "string" && "FolderSearch" in q)).toHaveLength(searches);
  const cancel = new Event("cancel", { cancelable: true }); fixture.host.querySelector("dialog")!.dispatchEvent(cancel);
  expect(cancel.defaultPrevented).toBe(false);
});

it("5.1 ignores an old search reply after editing", async () => {
  const old = deferred<FolderSearchWindow>(); let oldArgs: FolderSearchArgs = {};
  fixture = destinationFixture({ search: args => args.text === "old" ? (oldArgs = args, old.promise) : Promise.resolve(windowFor(args, [])) });
  await fixture.open(); await fixture.edit("old"); await fixture.edit("new"); old.resolve(windowFor(oldArgs)); await settle(); expect(list()).toBeNull();
});
it("5.1 ignores an old search reply after owner replacement", async () => {
  const replacement = deferred<FolderSearchWindow>(); let replaceArgs: FolderSearchArgs = {};
  fixture = destinationFixture({ search: args => (replaceArgs = args, replacement.promise) });
  await fixture.open(); await fixture.edit("old"); await fixture.requests.open("Move"); replacement.resolve(windowFor(replaceArgs)); await settle(); expect(list()).toBeNull();
});
it("5.1 ignores an old resolution after editing", async () => {
  const resolved = deferred<void>();
  fixture = destinationFixture({ resolve: async q => { await resolved.promise; return resolutionFor(q); } }); await fixture.open(); await fixture.edit("archive"); fixture.key("ArrowDown"); fixture.key("Enter");
  await fixture.edit("/out/report-v2.docx");
  const confirm = [...fixture.host.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Copy")!;
  confirm.focus(); resolved.resolve(); await settle();
  expect(fixture.input().value).toBe("/out/report-v2.docx"); expect(fixture.sent).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(confirm);
});
it("5.1 ignores an old resolution after dismissal", async () => {
  const dismissed = deferred<void>(); fixture = destinationFixture({ resolve: async q => { await dismissed.promise; return resolutionFor(q); } });
  await fixture.open(); await fixture.edit("archive"); fixture.key("ArrowDown"); fixture.key("Enter"); fixture.requests.dismiss();
  dismissed.resolve(); await settle(); expect(fixture.requests.state()).toBeNull();
});

it("5.1 IME and repeated Enter do not choose; moving above the first row restores literal Enter", async () => {
  fixture = destinationFixture({ literalValid: true }); await fixture.open(); await fixture.edit("archive");
  fixture.key("ArrowDown"); fixture.key("Enter", { isComposing: true }); fixture.key("Enter", { repeat: true }); await settle();
  expect(fixture.query.mock.calls.some(([q]) => typeof q !== "string" && "ResolveTransferDestination" in q)).toBe(false);
  fixture.key("ArrowUp"); expect(highlighted()).toBeNull(); fixture.key("Enter"); await settle();
  expect(fixture.sent).toHaveBeenCalledWith({ ConfirmTransfer: { capture: 1, destination: "archive", interpretation: "ExactPath" } });
});

it("5.1 Escape cancels a pending choice", async () => {
  const pending = deferred<void>();
  fixture = destinationFixture({ resolve: async q => { await pending.promise; return resolutionFor(q); } });
  await fixture.open(); await fixture.edit("archive"); fixture.key("ArrowDown"); fixture.key("Enter"); fixture.key("Escape");
  pending.resolve(); await settle(); expect(fixture.input().value).toBe("archive"); expect(list()).toBeNull();
});
it("5.1 replacement cannot receive an old resolved path", async () => {
  const replacement = deferred<void>();
  fixture = destinationFixture({ resolve: async q => { await replacement.promise; return resolutionFor(q); } });
  await fixture.open(); await fixture.edit("archive"); fixture.key("ArrowDown"); fixture.key("Enter");
  await fixture.requests.open("Move"); replacement.resolve(); await settle();
  expect(fixture.input().value).toBe("/out/"); expect(fixture.requests.state()?.operation).toBe("Move"); expect(fixture.sent).not.toHaveBeenCalled();
});

it("5.1 confirmation cannot submit the prior valid literal while a chosen favorite is resolving", async () => {
  const pending = deferred<void>();
  fixture = destinationFixture({ literalValid: true, resolve: async q => { await pending.promise; return resolutionFor(q); } });
  await fixture.open(); await fixture.edit("archive"); fixture.key("ArrowDown"); fixture.key("Enter"); await settle();
  const confirm = [...fixture.host.querySelectorAll<HTMLButtonElement>("button")].find(button => button.textContent === "Copy")!;
  expect(confirm.disabled).toBe(true);
  await fixture.requests.confirm(); expect(fixture.sent).not.toHaveBeenCalled();
  pending.resolve(); await settle(); expect(fixture.input().value).toBe(favorite().destination!.editable_text);
  expect(confirm.disabled).toBe(false); expect(fixture.sent).not.toHaveBeenCalled();
});

it("5.1 an in-flight literal confirmation and its accepted reply reject late search results", async () => {
  const search = deferred<FolderSearchWindow>(); const confirmation = deferred<QueryResult>(); let args: FolderSearchArgs = {};
  fixture = destinationFixture({ literalValid: true, search: query => { args = query; return search.promise; }, send: () => confirmation.promise });
  await fixture.open(); await fixture.edit("archive"); fixture.key("Enter"); await settle();
  search.resolve(windowFor(args)); await settle(); expect(list()).toBeNull(); expect(fixture.input().value).toBe("archive");
  confirmation.resolve({ TransferConfirmation: { job: 1, validation: { capture: 1, destination: "archive", resolved_destination: "archive", interpretation: "ExactPath", refusal: null } } });
  await settle(); expect(fixture.requests.state()).toBeNull(); expect(fixture.sent).toHaveBeenCalledTimes(1);
});

it("5.1 a favorites store error does not block an ordinary full path transfer", async () => {
  fixture = destinationFixture({ search: async () => { throw new Error("Favorites store is unreadable"); } });
  await fixture.open(); await fixture.edit("archive"); expect(fixture.host.textContent).toContain("Favorites store is unreadable");
  await fixture.edit("/out/report-v2.docx"); fixture.key("Enter"); await settle();
  expect(fixture.sent).toHaveBeenCalledWith({ ConfirmTransfer: { capture: 1, destination: "/out/report-v2.docx", interpretation: "ExactPath" } });
});
