import { createComponent, Show } from "solid-js";
import { render } from "solid-js/web";
import { vi } from "vitest";
import type { Command, FolderSearchArgs, FolderSearchRow, FolderSearchWindow, Query, QueryResult, TransferValidation } from "./generated/api";
import { TransferRequests } from "./transferRequest";
import { TransferRequestDialog } from "./keys/TransferRequestDialog";

export function deferred<T>() { let resolve!: (value: T) => void; const promise = new Promise<T>(yes => { resolve = yes; }); return { promise, resolve }; }
export async function settle() { for (let i = 0; i < 40; i++) await Promise.resolve(); }
export function favorite(id = "archive", availability: NonNullable<FolderSearchRow["destination"]>["availability"] = { kind: "available" }): FolderSearchRow {
  const target = { kind: "local" as const, segments: [{ kind: "text" as const, value: id }] };
  return { id: `result-${id}`, favorite_id: id, name: "Archive", group: "Work", path: `/data/${id}`, target,
    destination: { target, display: `/data/${id}`, editable_text: `/data/${id}/`, availability },
    availability: { kind: "ready" }, existing_tabs: [], recent: false };
}
export function windowFor(args: FolderSearchArgs, rows = [favorite()]): FolderSearchWindow {
  return { text: args.text!, source: "favorites", mode: "destination", generation: args.generation!, path_input: args.text?.startsWith("/") ?? false,
    rows, total: rows.length, offset: 0, more: false, revision: "search-revision", store_revision: "store-revision", quick_keys: [] };
}
export function resolutionFor(query: Query): QueryResult {
  if (typeof query === "string" || !("ResolveTransferDestination" in query)) throw new Error("Expected a destination resolution");
  return { TransferDestination: { generation: query.ResolveTransferDestination.query.generation,
    result_id: favorite().id, favorite_id: favorite().favorite_id, destination: favorite().destination! } };
}
export function destinationFixture(options: {
  search?: (args: FolderSearchArgs) => Promise<FolderSearchWindow>;
  resolve?: (query: Query) => Promise<QueryResult>;
  validate?: (capture: number, text: string) => Promise<TransferValidation>;
  literalValid?: boolean;
  send?: (command: Command) => Promise<QueryResult | null>;
} = {}) {
  let capture = 0;
  const sent = vi.fn(async (command: Command) => options.send ? options.send(command) : null);
  const query = vi.fn(async (q: Query): Promise<QueryResult> => {
    if (typeof q === "string") throw new Error("Unexpected query");
    if ("PrepareTransfer" in q) return { TransferDraft: { capture: ++capture, operation: q.PrepareTransfer.operation, count: 1, total_bytes: 13, destination: "/out/", origin: { kind: "pane", pane: "right" } } };
    if ("ValidateTransfer" in q) {
      const { capture, destination } = q.ValidateTransfer;
      return { TransferValidation: options.validate ? await options.validate(capture, destination) : {
        capture, destination, resolved_destination: destination,
        interpretation: destination.startsWith("/") || options.literalValid ? destination.endsWith("/") ? "Directory" : "ExactPath" : null,
        refusal: destination.startsWith("/") || options.literalValid ? null : "InvalidPath",
      } };
    }
    if ("ReleaseTransfer" in q) return { TransferReleased: q.ReleaseTransfer };
    if ("FolderSearch" in q) return { FolderSearch: options.search ? await options.search(q.FolderSearch.query) : windowFor(q.FolderSearch.query) };
    if ("ResolveTransferDestination" in q) return options.resolve ? options.resolve(q) : resolutionFor(q);
    throw new Error(`Unexpected query: ${JSON.stringify(q)}`);
  });
  const requests = new TransferRequests(async read => read(), query, sent);
  const host = document.createElement("div"); document.body.append(host);
  const dispose = render(() => createComponent(Show, { get when() { return requests.state()?.owner; }, keyed: true,
    children: () => createComponent(TransferRequestDialog, { requests }),
  }), host);
  const input = () => host.querySelector<HTMLInputElement>("input")!;
  const key = (key: string, init: KeyboardEventInit = {}) => input().dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true, ...init }));
  const edit = async (text: string) => { input().value = text; input().dispatchEvent(new Event("input", { bubbles: true })); await settle(); };
  return { requests, query, sent, host, input, key, edit, dispose, open: async () => { await requests.open("Copy"); await settle(); } };
}
