/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { render } from "solid-js/web";
import type { ApiError, DynamicResolveArgs, DynamicTargetResolution, FavoriteTarget, HotlistEntry } from "../generated/api";
const boundary = vi.hoisted(() => ({ query: vi.fn(), execute: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandGateway", () => ({ execute: boundary.execute }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {} }));
const { FavoritesManagerOverlay } = await import("./FavoritesManagerOverlay");
const context = { source: { pane: "right" as const, tab: 17, route_generation: 3 }, other: { pane: "left" as const, tab: 2, route_generation: 8 } };
const native: FavoriteTarget = { kind: "local", segments: [{ kind: "native", encoding: "windows_wide", hex: "00d8" }] };
let records: HotlistEntry[], dispose: (() => void) | undefined;
let prepare: (args: DynamicResolveArgs) => Promise<DynamicTargetResolution>;
const local: HotlistEntry = { id: "a", name: "Reports", path: "C:/literal/{GUID}/%/$/@", target: native, alias: "reports", quick_key: 2, group_id: "work", view: { hidden: "show" } };
function observation(args: DynamicResolveArgs, patch: Partial<DynamicTargetResolution> = {}): DynamicTargetResolution {
  const target = args.source.kind === "draft" ? args.source.target : native;
  return { intent: args.intent, generation: args.generation, source: args.source, store_revision: "r1", canonical_target: target,
    canonical_template: target.kind === "template" || target.kind === "remote_template" ? target.template : "", class: "no_io", status: "complete", progress: "normal",
    outcome: { kind: "resolved", destination: { target: native, path: "C:/core-preview", source: "favorites" } }, ...patch };
}
function error(kind: any, reason: string): ApiError { return { kind: { DynamicTarget: { error: kind } }, reason, action: null, target: null }; }
beforeEach(() => {
  records = [local]; boundary.query.mockReset(); boundary.execute.mockReset();
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
  prepare = async args => observation(args);
  boundary.query.mockImplementation(async (q: any) => {
    if (q === "Connections") return { Connections: [{ id: "server", nickname: "Server", host: "example" }] };
    if (q.ResolveFavoriteTarget) return { FavoriteTargetResolution: await prepare(q.ResolveFavoriteTarget.query) };
    return { Hotlist: { entries: q.Favorite ? records.filter(r => r.id === q.Favorite.id) : q.Hotlist.len === 0 ? [] : records,
      groups: [{ id: "work", name: "Work" }], total: records.length, revision: "r1", offset: 0, mutations_available: true } };
  });
  boundary.execute.mockImplementation(async (id: string, args: any) => {
    if (id === "folders.cancel") return "Ok";
    if (id === "folders.resolve") return { FolderDestination: { target: native, path: "C:/literal", source: "favorites" } };
    if (id === "hotlist.edit" || id === "hotlist.add") return { FavoriteMutation: { changed: true, record_id: "a", revision: "r2" } };
    throw new Error(`Unexpected ${id} ${JSON.stringify(args)}`);
  });
});
afterEach(async () => { dispose?.(); dispose = undefined; await settle(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
async function settle() { for (let i = 0; i < 90; i++) await Promise.resolve(); }
async function mount() { dispose = render(() => FavoritesManagerOverlay({ initialId: "a", context, onClose: () => {} }), document.body); await settle(); }
function field(id: string) { const found = document.getElementById(id) as HTMLInputElement | HTMLSelectElement; expect(found, id).not.toBeNull(); return found; }
function set(id: string, value: string) { const control = field(id); control.value = value; control.dispatchEvent(new Event(control instanceof HTMLSelectElement ? "change" : "input", { bubbles: true })); }
function button(text: string) { const found = [...document.querySelectorAll<HTMLButtonElement>("button")].find(b => b.textContent === text); expect(found, text).toBeDefined(); return found!; }
const writes = () => boundary.execute.mock.calls.filter(([id]) => id === "hotlist.edit" || id === "hotlist.add");
const queries = () => boundary.query.mock.calls.filter(([q]) => q.ResolveFavoriteTarget).map(([q]) => q.ResolveFavoriteTarget.query as DynamicResolveArgs);
const save = () => document.querySelector<HTMLButtonElement>('[data-testid="favorite-save"]')!;
function template(value: string): FavoriteTarget { return { kind: "template", template: value }; }
it("6.4 explicit Dynamic choice shows core conversion before explicit Save; Keep literal restores the original input", async () => {
  prepare = async args => {
    const literal = args.native_variables === "literal";
    return observation(args, { canonical_target: template(literal ? "%USERPROFILE%\\Projects" : "{env:USERPROFILE}\\Projects"), canonical_template: literal ? "%USERPROFILE%\\Projects" : "{env:USERPROFILE}\\Projects" });
  };
  await mount(); expect(queries()).toEqual([]);
  set("favorite-target-type", "dynamic"); set("favorite-path", "%USERPROFILE%\\Projects"); await settle();
  expect(document.body.textContent).toContain("{env:USERPROFILE}\\Projects"); expect(writes()).toEqual([]);
  expect(queries().at(-1)).toMatchObject({ source: { kind: "draft", target: template("%USERPROFILE%\\Projects") }, native_variables: "convert", allow_filesystem: false, context });
  button("Keep native forms literal").click(); await settle();
  expect(field("favorite-path").value).toBe("%USERPROFILE%\\Projects"); expect(queries().at(-1)?.native_variables).toBe("literal");
  button("Convert native forms").click(); await settle(); save().click(); await settle();
  expect(writes()[0]?.[1]).toMatchObject({ native_variables: "literal", expected_revision: "r1", mutation: { kind: "edit", record: { id: "a", target: { ...template("{env:USERPROFILE}\\Projects"), view: { hidden: "show" } }, alias: "reports", quick_key: 2, group_id: "work" } } });
  expect(boundary.execute.mock.calls.some(([id]) => id === "folders.resolve")).toBe(false);
});
it("6.4 typed non-ASCII byte error blocks Save, marks its UTF-16 position and retains the draft through discard protection", async () => {
  const input = "C:/é/😀/{YYYY}";
  const offset = new TextEncoder().encode(input.slice(0, input.indexOf("{"))).length;
  prepare = async args => observation(args, { canonical_target: null, canonical_template: null, class: null,
    outcome: { kind: "error", error: error({ kind: "invalid_template", offset, problem: "wrong_case", token: "YYYY", suggestion: "{yyyy}", record_id: "a" }, "Use {yyyy}") } });
  await mount(); set("favorite-target-type", "dynamic"); set("favorite-path", input); await settle();
  expect(save().disabled).toBe(true); expect(field("favorite-path").getAttribute("aria-invalid")).toBe("true");
  expect(document.body.textContent).toContain(`UTF-8 byte ${offset}`); expect(document.body.textContent).toContain("{yyyy}");
  button("Show error position").click();
  expect((field("favorite-path") as HTMLInputElement).selectionStart).toBe(input.indexOf("{"));
  button("Close").click(); await settle(); expect(document.querySelector('[role="alertdialog"]')).not.toBeNull();
  button("Keep editing").click(); await settle(); expect(field("favorite-path").value).toBe(input); expect(writes()).toEqual([]);
});
it("6.4 undefined warning does not block canonical Save; filesystem preview requires Show target", async () => {
  prepare = async args => args.source.kind === "draft" && args.source.target.kind === "template" && args.source.target.template === "{repo}/docs"
    ? observation(args, { class: "file_system", outcome: args.allow_filesystem ? { kind: "resolved", destination: { target: native, path: "C:/repository/docs", source: "favorites" } } : { kind: "error", error: error({ kind: "needs_resolution", template: "{repo}/docs" }, "Show target") } })
    : observation(args, { warnings: [{ kind: "undefined_variable", name: "UNSET" }], outcome: { kind: "error", error: error({ kind: "undefined_variable", name: "UNSET" }, "UNSET is undefined") } });
  await mount(); set("favorite-target-type", "dynamic"); set("favorite-path", "{env:UNSET}/docs"); await settle();
  expect(save().disabled).toBe(false); expect(document.body.textContent).toContain("UNSET");
  set("favorite-path", "{repo}/docs"); await settle(); expect(queries().every(q => !q.allow_filesystem)).toBe(true);
  button("Show target").click(); await settle(); expect(queries().at(-1)?.allow_filesystem).toBe(true); expect(document.body.textContent).toContain("C:/repository/docs");
});
it.each(["left", "right"])("6.4 %s side remote Dynamic uses core canonical input and rejects local tokens", async side => {
  records = [{ ...local, kind: "pair", pair: { left: { side: "left", target: native, path: "left", availability: { kind: "ready" }, view: { hidden: "show" } }, right: { side: "right", target: native, path: "right", availability: { kind: "ready" }, view: { hidden: "hide" } } } }];
  prepare = async args => {
    const target = args.source.kind === "draft" ? args.source.target : native;
    if (target.kind === "remote_template" && target.template === "{home}/logs") return observation(args, { canonical_target: null, canonical_template: null, class: null, outcome: { kind: "error", error: error({ kind: "local_only_token", token: "home", offset: 0 }, "home is local only") } });
    return observation(args, { canonical_target: { kind: "remote_template", connection_id: "server", template: "logs/{yyyy}" }, canonical_template: "logs/{yyyy}" });
  };
  await mount(); const prefix = `favorite-${side}`;
  set(prefix + "-target-kind", "saved_connection"); set(prefix + "-connection", "server"); set(prefix + "-target-type", "dynamic"); set(prefix + "-relative-path", "/logs/{yyyy}"); await settle();
  expect(queries().at(-1)).toMatchObject({ source: { kind: "draft", target: { kind: "remote_template", connection_id: "server", template: "/logs/{yyyy}" } } });
  expect(document.body.textContent).toContain("Canonical template: logs/{yyyy}"); expect(save().disabled).toBe(false);
  set(prefix + "-relative-path", "{home}/logs"); await settle(); expect(save().disabled).toBe(true); expect(document.body.textContent).toContain("Token home is only available for local folders."); expect(writes()).toEqual([]);
  set(prefix + "-relative-path", "/logs/{yyyy}"); await settle(); save().click(); await settle();
  expect(writes()[0]?.[1]).toMatchObject({ native_variables: "literal", expected_revision: "r1", mutation: { record: { [side]: { kind: "remote_template", connection_id: "server", template: "logs/{yyyy}", view: { hidden: side === "left" ? "show" : "hide" } } } } });
});
it.each(["left", "right"])("6.4 %s local Dynamic saves canonical identity with the other literal native side intact", async side => {
  records = [{ ...local, kind: "pair", pair: { left: { side: "left", target: native, path: "left�", availability: { kind: "ready" }, view: { hidden: "show" } }, right: { side: "right", target: native, path: "right�", availability: { kind: "ready" }, view: { hidden: "hide" } } } }];
  await mount(); set(`favorite-${side}-target-type`, "dynamic"); set(`favorite-${side}-path`, "{documents}/{yyyy}"); await settle();
  save().click(); await settle(); const other = side === "left" ? "right" : "left";
  expect(writes()[0]?.[1]).toMatchObject({ native_variables: "literal", mutation: { record: { [side]: { kind: "template", template: "{documents}/{yyyy}", view: { hidden: side === "left" ? "show" : "hide" } }, [other]: { ...native, view: { hidden: other === "left" ? "show" : "hide" } } } } });
});
it("6.4 both Dynamic sides can choose different input policies and Save their already displayed canonical targets once", async () => {
  const saved = template("C:/%LITERAL%/{yyyy}");
  records = [{ ...local, kind: "pair", pair: { left: { side: "left", target: saved, path: "display", availability: { kind: "ready" } }, right: { side: "right", target: native, path: "right", availability: { kind: "ready" } } } }];
  prepare = async args => {
    const target = args.source.kind === "draft" ? args.source.target : native;
    const canonical = target.kind === "template" && target.template === "%ROOT%/x" ? template("{env:ROOT}/x") : target;
    return observation(args, { canonical_target: canonical, canonical_template: canonical.kind === "template" ? canonical.template : "" });
  };
  await mount(); set("favorite-right-target-type", "dynamic"); set("favorite-right-path", "%ROOT%/x"); await settle();
  expect(document.body.textContent).toContain("{env:ROOT}/x"); expect(queries().at(-1)?.native_variables).toBe("convert");
  expect(queries()[0]?.native_variables).toBe("literal"); const count = queries().length;
  save().click(); await settle();
  expect(writes()[0]?.[1]).toMatchObject({ native_variables: "literal", mutation: { record: { left: saved, right: template("{env:ROOT}/x") } } });
  // Reload may preview the saved entry again, but Save itself never re-converts entered text.
  expect(queries().slice(count).every(q => q.native_variables === "literal")).toBe(true);
});
it("6.4 conversion errors select original entered UTF-8 offsets after native input and remote slash stripping", async () => {
  const entered = "C:/%ROOT%/é/😀/{YYYY}";
  const offset = new TextEncoder().encode(entered.slice(0, entered.indexOf("{YYYY}"))).length;
  prepare = async args => observation(args, { canonical_target: null, canonical_template: null, class: null, outcome: { kind: "error", error: error({ kind: "invalid_template", offset, problem: "wrong_case", suggestion: "{yyyy}" }, "Invalid entered text") } });
  await mount(); set("favorite-target-type", "dynamic"); set("favorite-path", entered); await settle(); button("Show error position").click();
  expect((field("favorite-path") as HTMLInputElement).selectionStart).toBe(entered.indexOf("{YYYY}")); expect(field("favorite-path").value).toBe(entered);
  const remote = "/é/😀/{home}"; const remoteOffset = new TextEncoder().encode(remote.slice(0, remote.indexOf("{home}"))).length;
  prepare = async args => observation(args, { canonical_target: null, canonical_template: null, class: null, outcome: { kind: "error", error: error({ kind: "local_only_token", offset: remoteOffset, token: "home" }, "home is local only") } });
  set("favorite-target-kind", "saved_connection"); set("favorite-connection", "server"); set("favorite-relative-path", remote); await settle(); button("Show error position").click();
  expect((field("favorite-relative-path") as HTMLInputElement).selectionStart).toBe(remote.indexOf("{home}")); expect(save().disabled).toBe(true);
});
it("6.4 an arriving live preview never dirties a loaded canonical favorite", async () => {
  records = [{ ...local, target: template("{home}/{yyyy}"), path: "display" }];
  let release: (() => void) | undefined;
  prepare = async args => new Promise(resolve => { release = () => resolve(observation(args)); });
  await mount(); expect(save().disabled).toBe(true); release!(); await settle();
  expect(document.body.textContent).toContain("C:/core-preview"); expect(save().disabled).toBe(true); expect(writes()).toEqual([]);
  button("Close").click(); await settle(); expect(document.querySelector('[role="alertdialog"]')).toBeNull();
});
it("6.4 draft protection updates Save and continue when the exact pending validation arrives", async () => {
  let release: (() => void) | undefined;
  prepare = async args => new Promise(resolve => { release = () => resolve(observation(args)); });
  await mount(); set("favorite-target-type", "dynamic"); set("favorite-path", "{home}/waiting"); await settle();
  button("Close").click(); await settle(); expect(button("Save and continue").disabled).toBe(true);
  release!(); await settle(); expect(button("Save and continue").disabled).toBe(false);
  expect(field("favorite-path").value).toBe("{home}/waiting"); expect(writes()).toEqual([]);
});
it("6.4 an explicit source change cannot silently reuse a saved-connection target as a local Folder", async () => {
  records = [{ ...local, target: { kind: "saved_connection", connection_id: "server", relative_path: "logs" }, path: "core remote display" }];
  await mount(); set("favorite-target-kind", "path"); await settle(); save().click(); await settle();
  expect(boundary.execute.mock.calls.find(([id]) => id === "folders.resolve")?.[1]).toMatchObject({ path: "core remote display", context });
  expect(writes()[0]?.[1]).toMatchObject({ mutation: { record: { target: { ...native, view: { hidden: "show" } } } } });
});
it("6.4 loaded canonical targets and native literal sides survive metadata edits and swapping without conversion", async () => {
  const canonical = template("C:/%LITERAL%/{yyyy}");
  records = [{ ...local, kind: "pair", pair: { left: { side: "left", target: canonical, path: "display is not template", availability: { kind: "ready" }, view: { hidden: "show" } }, right: { side: "right", target: native, path: "lossy�", availability: { kind: "ready" }, view: { hidden: "hide" } } } }];
  await mount(); expect(field("favorite-left-path").value).toBe("C:/%LITERAL%/{yyyy}");
  expect(queries().every(q => q.native_variables === "literal")).toBe(true);
  set("favorite-name", "Metadata"); button("Swap sides").click(); await settle(); save().click(); await settle();
  expect(writes()[0]?.[1]).toMatchObject({ native_variables: "literal", mutation: { record: { name: "Metadata", left: { ...native, view: { hidden: "hide" } }, right: { ...canonical, view: { hidden: "show" } } } } });
  expect(queries().every(q => q.native_variables === "literal")).toBe(true);
});
it("6.4 a late valid response cannot enable Save or overwrite a newer invalid draft", async () => {
  let release: (() => void) | undefined;
  prepare = async args => {
    if (args.source.kind === "draft" && args.source.target.kind === "template" && args.source.target.template === "{home}/old") return new Promise(resolve => { release = () => resolve(observation(args)); });
    return observation(args, { canonical_target: null, canonical_template: null, class: null, outcome: { kind: "error", error: error({ kind: "invalid_template", offset: 0, problem: "unknown_token" }, "Invalid current draft") } });
  };
  await mount(); set("favorite-target-type", "dynamic"); set("favorite-path", "{home}/old"); await settle();
  set("favorite-path", "{bad}"); await settle(); release!(); await settle();
  expect(field("favorite-path").value).toBe("{bad}"); expect(save().disabled).toBe(true); expect(document.body.textContent).toContain("Invalid template.");
  expect(writes()).toEqual([]);
});
it("6.4 Cancel preview cancels the real owner without starting replacement work or changing the draft", async () => {
  prepare = async args => observation(args, { class: "file_system", status: "pending", outcome: null });
  await mount(); set("favorite-target-type", "dynamic"); set("favorite-path", "{repo}/docs"); await settle();
  const before = queries().length; const active = queries().at(-1)!;
  button("Cancel preview").click(); await settle();
  expect(queries()).toHaveLength(before); expect(boundary.execute.mock.calls.some(([id, args]) => id === "folders.cancel" && args.intent === active.intent)).toBe(true);
  expect(field("favorite-path").value).toBe("{repo}/docs"); expect(document.body.textContent).toContain("Resolution cancelled."); expect(writes()).toEqual([]);
});
