/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { CoreError } from "../coreError";
import type { AliasPathError, FolderDestinationResolution, Query, ResolvedAliasPath } from "../generated/api";
import { createFindController, FIND_MAX_ROOTS } from "./find";
import { findBackend } from "./findTestBackend";
import { aliasExpectation } from "./aliasPath";
import { byTestId, clickTestId, mountWith, settle, typeInto, unmountAll } from "./findOverlayHarness";

const local = (text: string, folder = "project", revision = "one"): ResolvedAliasPath => ({
  text, alias: "proj", favorite_id: "project-id", label: "Project files", rest: "", bare: true,
  directory_intent: false, store_revision: revision, display: `/${folder}`,
  target: { kind: "local", segments: [{ kind: "text", value: folder }] },
});
const refusal = (error: AliasPathError) => new CoreError({ kind: { AliasPath: { error } }, reason: error.kind, target: null, action: null });
const unknown = (text: string): AliasPathError => ({ kind: "unknown_alias", text, entered_name: "missing", literal_hint: "./@missing", suggestions: [] });
const answer = (alias: ResolvedAliasPath, generation: number): FolderDestinationResolution => ({
  alias, generation, destination: { target: alias.target, display: alias.display, editable_text: `${alias.display}/`, availability: { kind: "available" } },
});
let controllers: ReturnType<typeof createFindController>[] = [];
afterEach(() => { unmountAll(); controllers.forEach(c => c.stopPolling()); controllers = []; });

async function setup(options: { resolve?: (text: string, generation: number) => Promise<FolderDestinationResolution>; refuse?: (args: Record<string, unknown>) => unknown } = {}) {
  const backend = findBackend({ hits: [{ path: "/prior/keep.txt" }], roots: ["/prior"], live: true, complete: false, refuse: options.refuse });
  const queries: Query[] = [];
  const clear = vi.fn(clearInterval);
  const controller = createFindController({ query: async q => {
    queries.push(q);
    if (typeof q === "object" && "ResolveTransferDestination" in q) {
      const args = q.ResolveTransferDestination.query;
      if (args.input.kind !== "path") throw new Error("raw path required");
      return { TransferDestination: await (options.resolve?.(args.input.text, args.generation) ?? Promise.resolve(args.input.text.startsWith("@") ? answer(local(args.input.text), args.generation) : { generation: args.generation, destination: { target: local(args.input.text).target, display: args.input.text, availability: { kind: "available" } } })) };
    }
    return backend.query(q);
  }, dispatch: backend.dispatch, pollMs: 60_000, clearInterval: clear });
  controllers.push(controller);
  mountWith(controller, { activePanePath: "/prior", resumeOnMount: true }); await settle();
  return { controller, backend, queries, clear };
}

it("previews the raw root without replacing results and submits its exact typed expectation", async () => {
  const { controller, backend, queries } = await setup();
  const before = controller.snapshot();
  await typeInto("find-root-input", "@proj");
  expect(byTestId("find-root-alias-preview").textContent).toContain("/project");
  expect(byTestId("find-root-alias-preview").textContent).toContain("Project files");
  expect(queries.some(q => typeof q === "object" && "ResolveTransferDestination" in q && q.ResolveTransferDestination.query.input.kind === "path" && q.ResolveTransferDestination.query.input.text === "@proj")).toBe(true);
  expect(controller.snapshot().hits).toEqual(before.hits); expect(backend.starts()).toEqual([]);
  await controller.start();
  expect(backend.starts()[0]).toMatchObject({ root: "@proj", alias_expectations: [{ root_index: 0, expectation: aliasExpectation(local("@proj")) }] });
});

it("keeps unknown input, previous results and uninterrupted polling through refusal", async () => {
  const { controller, clear } = await setup({ resolve: async text => { throw refusal(unknown(text)); }, refuse: () => refusal(unknown("@missing")) });
  const before = controller.snapshot();
  await typeInto("find-root-input", "@missing");
  expect(byTestId("find-root-error").textContent).toContain("./@missing");
  clear.mockClear();
  await controller.start();
  expect(controller.snapshot()).toMatchObject({ session: before.session, hits: before.hits, polling: true, errorField: "root" });
  expect(byTestId<HTMLInputElement>("find-root-input").value).toBe("@missing");
  expect(clear).not.toHaveBeenCalled();
});

it("shows a stale fresh root and requires another deliberate Start with the new fence", async () => {
  const fresh = local("@proj", "changed", "two"); let calls = 0;
  const { controller, backend } = await setup({ refuse: () => ++calls === 1 ? refusal({ kind: "stale_resolution", text: "@proj", expected_revision: "one", current_revision: "two", current: { kind: "resolved", resolution: fresh } }) : null });
  const prior = controller.snapshot(); await typeInto("find-root-input", "@proj"); await controller.start(); await settle();
  expect(controller.snapshot()).toMatchObject({ session: prior.session, hits: prior.hits, polling: true, errorField: "root" });
  expect(byTestId("find-root-alias-preview").textContent).toContain("/changed");
  expect(backend.starts()).toHaveLength(1);
  await controller.start();
  expect(backend.starts()[1]).toMatchObject({ alias_expectations: [{ root_index: 0, expectation: aliasExpectation(fresh) }] });
  await settle();
  expect(document.body.textContent).not.toContain("activate again");
});

it("drops old and wrong-generation preview answers without touching the search session", async () => {
  let land!: (value: FolderDestinationResolution) => void;
  const { controller } = await setup({ resolve: async (text, gen) => text === "@slow" ? new Promise(resolve => { land = resolve; }) : answer(local(text, "newest"), text === "@wrong" ? gen - 1 : gen) });
  const prior = controller.snapshot(); await typeInto("find-root-input", "@slow"); await typeInto("find-root-input", "@new");
  land(answer(local("@slow", "obsolete"), 2)); await settle();
  expect(byTestId("find-root-alias-preview").textContent).toContain("/newest");
  expect(document.body.textContent).not.toContain("/obsolete");
  await typeInto("find-root-input", "@wrong");
  expect(document.body.textContent).not.toContain("Project files");
  expect(controller.snapshot()).toMatchObject({ session: prior.session, hits: prior.hits });
});

it.each([true, false])("renders remote preview and cached connection state (mounted=%s) without opening it", async mounted => {
  const remote: ResolvedAliasPath = { ...local("@nas"), display: "SFTP · NAS · photos", connection_label: "Research NAS", target: { kind: "saved_connection", connection_id: "nas", relative_path: "photos" } };
  const { backend } = await setup({ resolve: async (_text, gen) => ({ ...answer(remote, gen), destination: { target: remote.target, display: remote.display, availability: mounted ? { kind: "available" } : { kind: "not_connected", connection_id: "nas", label: "Research NAS" } } }) });
  await typeInto("find-root-input", "@nas");
  expect(byTestId("find-root-alias-preview").textContent).toContain("Research NAS");
  expect(document.body.textContent?.includes("not connected")).toBe(!mounted);
  expect(backend.commands).toEqual([]);
});

it("keeps mixed custom roots raw with indexed fences and the existing list bound", async () => {
  const { controller, backend } = await setup({ resolve: async (text, gen) => text === "@proj" ? answer(local(text), gen) : { generation: gen, destination: { target: local(text).target, display: text, availability: { kind: "available" } } } });
  await typeInto("find-root-input", "/ordinary"); await clickTestId("find-root-add");
  await typeInto("find-root-input", "@proj"); await clickTestId("find-root-add");
  expect(controller.snapshot().form.roots.map(r => r.path)).toEqual(["/ordinary", "@proj"]);
  await controller.start();
  expect(backend.starts()[0]).toMatchObject({ roots: [{ path: "/ordinary" }, { path: "@proj" }], alias_expectations: [{ root_index: 1, expectation: aliasExpectation(local("@proj")) }] });
  for (let n = controller.snapshot().form.roots.length; n < FIND_MAX_ROOTS; n++) expect(controller.addRoot({ path: `/folder-${n}` })).toBe(true);
  expect(controller.addRoot({ path: "/overflow" })).toBe(false);
  expect(controller.snapshot().form.roots).toHaveLength(FIND_MAX_ROOTS);
});

it("never sends alias text or transient fences to saved criteria", async () => {
  const { controller, backend } = await setup(); await typeInto("find-root-input", "@proj");
  await controller.saveCurrent("Alias draft");
  const saved = backend.commands.filter(c => typeof c === "object" && "Execute" in c && c.Execute.id === "find.saved.save");
  expect(JSON.stringify(saved)).not.toContain("@proj");
  expect(JSON.stringify(saved)).not.toContain("alias_expectations");
  expect(controller.saved().feedback?.text).toContain("resolved folder paths");
});

it("waits for classification before Start or Save and ignores a superseded pending Start", async () => {
  const pending = new Map<string, (value: FolderDestinationResolution) => void>();
  const generations = new Map<string, number>();
  const { controller, backend } = await setup({ resolve: (text, gen) => {
    if (text === "/prior") return Promise.resolve({ generation: gen, destination: { target: local(text).target, display: text, availability: { kind: "available" } } });
    generations.set(text, gen);
    return new Promise(resolve => pending.set(text, resolve));
  } });
  await typeInto("find-root-input", "@wait");
  const start = controller.start(); const save = controller.saveCurrent("Pending"); await settle();
  expect(backend.starts()).toEqual([]);
  expect(backend.commands).toEqual([]);
  pending.get("@wait")!(answer(local("@wait"), generations.get("@wait")!)); await Promise.all([start, save]);
  expect(backend.starts()[0]).toMatchObject({ alias_expectations: [{ root_index: 0, expectation: aliasExpectation(local("@wait")) }] });
  expect(backend.commands.filter(c => typeof c === "object" && "Execute" in c && c.Execute.id === "find.saved.save")).toEqual([]);
  await typeInto("find-root-input", "@obsolete"); const obsoleteStart = controller.start();
  await typeInto("find-root-input", "@newer");
  pending.get("@obsolete")!(answer(local("@obsolete"), generations.get("@obsolete")!)); await obsoleteStart;
  expect(backend.starts()).toHaveLength(1);
});

it("refuses saving accepted native alias drafts while preserving ordinary unstarted saves", async () => {
  const native = { ...local("@native"), target: { kind: "local" as const, segments: [{ kind: "native" as const, encoding: "unix-bytes", hex: "ff" }] } };
  const { controller, backend } = await setup({ resolve: async (text, gen) => text === "@native" ? answer(native, gen) : { generation: gen, destination: { target: local(text).target, display: text, availability: { kind: "available" } } } });
  await typeInto("find-root-input", "/ordinary"); controller.setForm({ name: "unsent", content: "preserve" });
  expect(await controller.saveCurrent("Ordinary")).toBe(true);
  await typeInto("find-root-input", "@native"); await controller.start();
  const before = controller.snapshot(); controller.setForm({ name: "changed", content: "new content" });
  expect(await controller.saveCurrent("Native")).toBe(false);
  expect(controller.snapshot()).toMatchObject({ session: before.session, hits: before.hits, form: { root: "@native", name: "changed", content: "new content" } });
  const writes = backend.commands.filter(c => typeof c === "object" && "Execute" in c && c.Execute.id === "find.saved.save");
  expect(writes).toHaveLength(1);
  expect(writes[0]).toMatchObject({ Execute: { args: { criteria: { root: "/ordinary", name: "unsent", content: "preserve" } } } });
});

it("fails closed on saving raw text whose preview echo cannot be trusted", async () => {
  const { controller, backend } = await setup({ resolve: async (text, gen) => answer(local(text), gen - 1) });
  await typeInto("find-root-input", "@wrong");
  expect(await controller.saveCurrent("Unverified")).toBe(false);
  expect(backend.commands).toEqual([]);
  expect(controller.saved().feedback?.text).toMatch(/preview|full path/i);
});

it.each<AliasPathError>([
  { kind: "invalid_alias_path", text: "@broken", reason: "escapes_target" },
  { kind: "alias_unavailable", text: "@broken", cause: "no_store" },
  { kind: "not_connected", text: "@broken", alias: "broken", connection_id: "nas", connection_label: "Research NAS" },
])("keeps a prior live session for typed $kind failures", async failure => {
  const { controller, clear } = await setup({ resolve: async text => { throw refusal({ ...failure, text }); }, refuse: () => refusal(failure) });
  const prior = controller.snapshot(); await typeInto("find-root-input", failure.text); clear.mockClear();
  await controller.start(); await settle();
  expect(controller.snapshot()).toMatchObject({ session: prior.session, hits: prior.hits, polling: true, errorField: "root" });
  expect(byTestId("find-root-error").textContent).not.toBe("");
  expect(clear).not.toHaveBeenCalled();
});

it("renders a stale root's current typed failure beside the field", async () => {
  const { controller } = await setup({ refuse: () => refusal({ kind: "stale_resolution", text: "@proj", expected_revision: "one", current: { kind: "error", error: unknown("@proj") } }) });
  await typeInto("find-root-input", "@proj"); await controller.start(); await settle();
  expect(byTestId("find-root-error").textContent).toContain("./@missing");
});

it("rechecks a disconnected remote on Start and refreshes availability after acceptance", async () => {
  let mounted = false;
  const remote: ResolvedAliasPath = { ...local("@nas"), connection_label: "Research NAS", target: { kind: "saved_connection", connection_id: "nas", relative_path: "photos" } };
  const { controller, backend } = await setup({ resolve: async (_text, gen) => ({ ...answer(remote, gen), destination: { target: remote.target, display: "Research NAS/photos", availability: mounted ? { kind: "available" } : { kind: "not_connected", connection_id: "nas", label: "Research NAS" } } }) });
  await typeInto("find-root-input", "@nas"); expect(byTestId("find-root-error").textContent).toContain("not connected");
  mounted = true; await controller.start(); await settle();
  expect(backend.starts()[0]).toMatchObject({ root: "@nas", alias_expectations: [{ root_index: 0, expectation: aliasExpectation(remote) }] });
  expect(document.body.textContent).not.toContain("not connected");
});

it("refreshes a repaired alias on Start without starting until its new destination is reviewed", async () => {
  let repaired = false;
  const { controller, backend } = await setup({ resolve: async (text, gen) => { if (!repaired) throw refusal(unknown(text)); return answer(local(text, "repaired"), gen); }, refuse: () => null });
  await typeInto("find-root-input", "@missing"); const prior = controller.snapshot(); repaired = true;
  await controller.start(); await settle();
  expect(backend.starts()).toEqual([]);
  expect(byTestId("find-root-alias-preview").textContent).toContain("/repaired");
  expect(controller.snapshot()).toMatchObject({ session: prior.session, hits: prior.hits, polling: true });
  await controller.start();
  expect(backend.starts()[0]).toMatchObject({ alias_expectations: [{ root_index: 0, expectation: aliasExpectation(local("@missing", "repaired")) }] });
});

it("refreshes an unavailable alias on reopen without replacing the prior session", async () => {
  let repaired = false;
  const { controller, backend } = await setup({ resolve: async (text, gen) => { if (!repaired) throw refusal({ kind: "alias_unavailable", text, cause: "no_valid_revision" }); return answer(local(text, "reopened"), gen); } });
  await typeInto("find-root-input", "@proj"); const prior = controller.snapshot();
  controller.hide(); repaired = true; await controller.resume(); await settle();
  expect(byTestId("find-root-alias-preview").textContent).toContain("/reopened");
  expect(controller.snapshot()).toMatchObject({ session: prior.session, hits: prior.hits, polling: true });
  expect(backend.starts()).toEqual([]);
});

it("retains a refused remote's displayed fence so the next Start can recheck a newly opened mount", async () => {
  let mounted = false;
  const remote: ResolvedAliasPath = { ...local("@nas"), connection_label: "Research NAS", target: { kind: "saved_connection", connection_id: "nas", relative_path: "photos" } };
  const failure: AliasPathError = { kind: "not_connected", text: "@nas", alias: "nas", connection_id: "nas", connection_label: "Research NAS" };
  const { controller, backend } = await setup({ resolve: async (_text, gen) => ({ ...answer(remote, gen), destination: { target: remote.target, display: "Research NAS/photos", availability: mounted ? { kind: "available" } : { kind: "not_connected", connection_id: "nas", label: "Research NAS" } } }), refuse: () => mounted ? null : refusal(failure) });
  await typeInto("find-root-input", "@nas"); const prior = controller.snapshot(); await controller.start();
  expect(controller.snapshot()).toMatchObject({ session: prior.session, hits: prior.hits, polling: true });
  mounted = true; await controller.start(); await settle();
  expect(backend.starts()).toHaveLength(2);
  expect(backend.starts()[1]).toMatchObject({ alias_expectations: [{ root_index: 0, expectation: aliasExpectation(remote) }] });
  expect(document.body.textContent).not.toContain("not connected");
});
