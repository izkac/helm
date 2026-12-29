/** @vitest-environment jsdom */
import { afterEach, beforeAll, expect, it } from "vitest";
import { render } from "solid-js/web";
import { CoreCommandGateway } from "./coreCommandGateway";
import { TransferRequestDialog } from "./keys/TransferRequestDialog";
import type { Command, Query, QueryResult, TransferDraft, TransferValidation } from "./generated/api";

beforeAll(() => {
  HTMLDialogElement.prototype.showModal = function () { this.setAttribute("open", ""); };
  HTMLDialogElement.prototype.close = function () { this.removeAttribute("open"); this.dispatchEvent(new Event("close")); };
});
const disposers: (() => void)[] = [];
afterEach(() => { disposers.splice(0).forEach(f => f()); document.body.innerHTML = ""; });
async function flush() { for (let i = 0; i < 20; i++) await Promise.resolve(); }
function deferred<T>() { let resolve!: (value: T) => void; const promise = new Promise<T>(yes => { resolve = yes; }); return { promise, resolve }; }

export function fixture(count = 1, total: number | null = 19, validate?: (v: {capture: number; destination: string}) => Promise<TransferValidation>) {
  const sent: Command[] = [];
  const probes: {capture: number; destination: string}[] = [];
  let capture = 0;
  const draft: Omit<TransferDraft, "capture" | "operation"> = { count, total_bytes: total, destination: "/out", origin: { kind: "pane", pane: "left" } };
  const query = async (q: Query): Promise<QueryResult> => {
    if (typeof q !== "string" && "PrepareTransfer" in q) return { TransferDraft: { ...draft, capture: ++capture, operation: q.PrepareTransfer.operation } };
    if (typeof q !== "string" && "ValidateTransfer" in q) {
      const v = q.ValidateTransfer;
      probes.push(v);
      return { TransferValidation: validate ? await validate(v) : { ...v, interpretation: count > 1 || v.destination === "/out" || v.destination.endsWith("/") ? "Directory" : "ExactPath", resolved_destination: v.destination, refusal: null } };
    }
    return { TransferReleased: { capture } };
  };
  const gateway = new CoreCommandGateway(async c => { sent.push(c); return null; }, query);
  const host = document.createElement("div"); document.body.append(host);
  async function open() {
    await gateway.execute("file.copy"); await flush();
    disposers.push(render(() => TransferRequestDialog({ requests: gateway.transfers }), host));
    return host.querySelector("input")!;
  }
  async function edit(value: string) {
    const input = host.querySelector("input")!; input.value = value; input.dispatchEvent(new Event("input", { bubbles: true })); await flush();
  }
  return { gateway, host, sent, probes, open, edit, draft };
}

it("5.2 shows actual Directory then ambiguous single-item ExactPath before confirmation, preserving raw spaces", async () => {
  const f = fixture(); await f.open();
  expect(f.host.textContent).toContain("Directory");
  await f.edit("/out/  missing directory");
  expect(f.host.textContent).toContain("Exact path");
  expect(f.host.textContent).toContain("new name");
  expect(f.gateway.transfers.state()?.destination).toBe("/out/  missing directory");
  await f.edit("/out/missing/");
  expect(f.host.textContent).toContain("Directory");
});

it("5.2 many items display directory meaning even for missing target", async () => {
  const f = fixture(3); await f.open(); await f.edit("/missing");
  expect(f.host.textContent).toContain("Directory");
  expect(f.host.textContent).toContain("original names");
});

it("5.2 current owner is revalidated after old blocked probe finishes without using obsolete meaning", async () => {
  const old = deferred<TransferValidation>();
  const f = fixture(1, 19, async v => f.probes.length === 1 ? old.promise : { ...v, interpretation: "ExactPath", resolved_destination: v.destination, refusal: null });
  await f.open();
  f.gateway.transfers.dismiss();
  await f.gateway.execute("file.move");
  f.gateway.transfers.edit("/out/current"); await flush();
  expect(f.probes).toHaveLength(1);
  expect(f.gateway.transfers.state()?.destination).toBe("/out/current");
  old.resolve({ capture: 1, destination: "/out", interpretation: "Directory", refusal: "StaleCapture" });
  await flush();
  expect(f.probes.at(-1)?.destination).toBe("/out/current");
  expect(f.gateway.transfers.state()?.validation?.interpretation).toBe("ExactPath");
  expect(f.sent).toEqual([]);
});
