/** @vitest-environment jsdom */
import { expect, it } from "vitest";
import { fixture } from "./transferRequestMeaning.dom.test";

it("5.3 rendered captured summary states actual count and known total or Unknown", async () => {
  const sources = [new Uint8Array([1, 2, 3]), new Uint8Array([5, 7])];
  const bytes = sources.reduce((n, p) => n + p.byteLength, 0);
  const f = fixture(sources.length, bytes); await f.open();
  expect(f.host.textContent).toContain(`${sources.length} items`);
  expect(f.host.textContent).toContain(`Total: ${bytes} B`);
});
it("5.3 Unknown is explicit rather than zero", async () => {
  const unknown = fixture(1, null); await unknown.open();
  expect(unknown.host.textContent).toContain("Unknown");
  expect(unknown.host.textContent).not.toContain("Total: 0");
});

it("5.3 typed missing-directory refusal remains visible next to an editable unchanged destination and creates nothing", async () => {
  const f = fixture(2, 18, async v => ({ ...v, interpretation: "Directory", resolved_destination: v.destination, refusal: v.destination.endsWith("missing/") ? "MissingDirectory" : null }));
  await f.open(); await f.edit("/out/missing/");
  expect(f.host.textContent).toContain("folder does not exist");
  expect(f.host.querySelector("input")?.disabled).toBe(false);
  expect(f.host.querySelector("input")?.value).toBe("/out/missing/");
  await f.gateway.transfers.confirm();
  expect(f.sent).toEqual([]);
  expect(f.gateway.transfers.state()).not.toBeNull();
  await f.edit("/out");
  expect(f.host.textContent).not.toContain("folder does not exist");
});
