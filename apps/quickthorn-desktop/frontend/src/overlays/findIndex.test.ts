/** @vitest-environment jsdom */
import { afterEach, expect, it } from "vitest";
import { CoreError } from "../coreError";
import type { FindCoverage, FindIndexStatus, Query } from "../generated/api";
import { createFindController } from "./find";
import { byTestId, clickTestId, mountWith, settle, typeInto, unmountAll } from "./findOverlayHarness";
import { findBackend } from "./findTestBackend";

afterEach(unmountAll);

const root = "/search";
const status: FindIndexStatus = {
  probe: { backend: "everything", availability: { kind: "available", freshness: { kind: "live" } } },
  roots: [{ root: { path: root }, coverage: { kind: "covered" } }],
};
const omission = "Hidden folders may be absent";
const coverage: FindCoverage = {
  complete: true,
  roots: [{
    state: "complete",
    source: { kind: "index", backend: "everything", freshness: { kind: "live" }, omissions: [omission], stale_entries: 2, limited: true },
  }],
};

function mountIndex(indexStatus = status, indexCoverage = coverage, setting: Promise<"off" | "auto"> = Promise.resolve("auto")) {
  let folderSearch = false;
  const backend = findBackend({
    hits: [{ path: root + "/report.txt" }],
    outcome: "complete_from_index",
    coverage: indexCoverage,
    refuse: (args) => args.index === "require" ? new CoreError({
      kind: { IndexUnavailable: { reason: "root_not_covered", root: { path: root } } },
      reason: "The index does not cover this folder.",
    }) : undefined,
  });
  const queries: Query[] = [];
  const controller = createFindController({
    query: async (q) => {
      queries.push(q);
      if (q === "Settings") return { Settings: { find: { use_system_index: await setting } } } as never;
      if (typeof q === "object" && "FindIndexStatus" in q) return { FindIndexStatus: indexStatus };
      const result = await backend.query(q);
      if (folderSearch && "FindStatus" in result) {
        return { FindStatus: { ...result.FindStatus, coverage: { complete: true, roots: [{ state: "complete" }] } } };
      }
      return result;
    },
    dispatch: async (command) => {
      const result = await backend.dispatch(command);
      if (typeof command === "object" && "Execute" in command && command.Execute.id === "find.start") {
        folderSearch = (command.Execute.args as { index?: string } | undefined)?.index === "off";
        backend.settleAs(folderSearch ? "exhausted" : "complete_from_index");
      }
      return result;
    },
  });
  mountWith(controller, { activePanePath: root });
  return { backend, controller, queries };
}

async function changeMethod(value: string) {
  const method = byTestId<HTMLSelectElement>("find-search-method");
  method.value = value;
  method.dispatchEvent(new Event("change", { bubbles: true }));
  await settle();
}

it("does not probe while the stored folder-only choice is still loading", async () => {
  let finish!: (mode: "off") => void;
  const { queries } = mountIndex(status, coverage, new Promise(resolve => { finish = resolve; }));
  await settle();
  finish("off");
  await settle();
  expect(byTestId<HTMLSelectElement>("find-search-method").value).toBe("off");
  expect(queries.filter(q => typeof q === "object" && "FindIndexStatus" in q)).toEqual([]);
});

it("prefills Search method and asks for coverage of the draft without forcing a probe", async () => {
  const { backend, queries } = mountIndex();
  await settle();
  const method = byTestId<HTMLSelectElement>("find-search-method");
  expect(method.value).toBe("auto");
  expect([...method.options].map((option) => option.label)).toEqual([
    "Search folders", "Auto", "Index only",
  ]);
  expect(queries).toContainEqual({ FindIndexStatus: { roots: [{ path: root }] } });
  await changeMethod("require");
  await settle();
  expect(byTestId("find-index-availability").textContent).toContain(root + " · Covered");
  expect(backend.starts()).toEqual([]);
});

it("keeps the submitted label and rows on refusal and retries the submitted criteria as folders", async () => {
  const { backend, controller } = mountIndex();
  await settle();
  await typeInto("find-name-input", "report");
  await clickTestId("find-start");
  const started = backend.starts()[0];
  expect(started).toMatchObject({ name: "report", index: "auto" });
  const hits = controller.snapshot().hits;
  expect(hits.map((hit) => hit.path)).toContain(root + "/report.txt");
  const footer = byTestId("find-footer").textContent ?? "";
  expect(footer).toContain("From the Everything index · live");
  expect(footer).toContain(omission);
  expect(footer).toContain(coverage.roots?.[0]?.source?.kind === "index"
    ? String(coverage.roots[0].source.stale_entries) + " stale entries"
    : "missing fixture");
  expect(footer).toContain("Partial coverage");
  expect(footer.trim()).not.toMatch(/^Complete ·/);

  await clickTestId("find-edit-criteria");
  await typeInto("find-name-input", "different");
  await changeMethod("require");
  await clickTestId("find-start");
  expect(byTestId("find-index-error").textContent).toContain("does not cover");
  expect(controller.snapshot().hits).toEqual(hits);
  expect(byTestId("find-footer").textContent).toBe(footer);

  await clickTestId("find-search-folders");
  expect(backend.starts().at(-1)).toEqual({ ...started, index: "off" });
  expect(byTestId("find-footer").textContent?.trim()).toMatch(/^Complete ·/);
});

it("keeps methods selectable and only details an unavailable index for Index only", async () => {
  const fix = "Use Search folders on this platform.";
  mountIndex({ probe: { availability: { kind: "unavailable", reason: "no_backend", fix } } });
  await settle();
  expect(byTestId<HTMLSelectElement>("find-search-method").disabled).toBe(false);
  expect(byTestId("find-index-availability").textContent).toContain("Folder scan");
  await changeMethod("require");
  expect(byTestId("find-index-availability").textContent).toContain(fix);
  await changeMethod("off");
  expect(byTestId("find-index-availability").hidden).toBe(true);
});
