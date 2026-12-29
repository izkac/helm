/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { setup, picker, settle, press, button, native } = await import("./dynamicPickerFixture");
const { CoreError } = await import("../coreError");
const { DynamicDraftDetail } = await import("./DynamicDraftDetail");
let dispose: (() => void) | undefined;
beforeEach(() => setup(boundary));
afterEach(async () => { dispose?.(); dispose = undefined; await settle(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
it("GROUP6 R2 presents an undefined variable once with its cause-specific actions", async () => {
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => {
    if (c.Execute?.id === "folders.open") throw new CoreError({ kind: { DynamicTarget: { error: { kind: "undefined_variable", name: "PROJECT" } } }, reason: 'Dynamic favorite target: UndefinedVariable { name: "PROJECT" }', target: "date", action: null });
    return send(c);
  });
  const view = await picker(); dispose = view.dispose; press(view.input, "Enter"); await settle();
  expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).toContain("Variable PROJECT is undefined on this machine.");
  expect(document.querySelectorAll('[role="alert"]')).toHaveLength(1);
  expect(document.body.textContent).not.toContain("UndefinedVariable {");
  expect(button("Edit favorite…")).toBeDefined(); expect(button("Retry")).toBeDefined();
  expect(view.confirmed).not.toHaveBeenCalled();
});
it("GROUP6 R2 a missing folder shows one concise cause without dumping its native plan", async () => {
  const send = boundary.send.getMockImplementation()!;
  boundary.send.mockImplementation(async (c: any) => c.Execute?.id === "folders.open" ? { FolderOpen: { intent: c.Execute.args.intent, status: "missing_folder",
    error: { kind: { DynamicTarget: { error: { kind: "missing_folder", plan: { resolved: { target: native, path: "C:/Reports/2027/01", source: "favorites" }, missing: [{ kind: "text", value: "2027" }], creatable: true } } } }, reason: "MissingFolderPlan { existing_ancestor: Some(Local), base: None }", target: "date", action: null } } } : send(c));
  const view = await picker(); dispose = view.dispose; press(view.input, "Enter"); await settle();
  expect(document.querySelector('[aria-label="Dynamic target details"]')?.textContent).toContain("This folder does not exist.");
  expect(document.querySelectorAll('[role="alert"]')).toHaveLength(1);
  expect(document.body.textContent).not.toMatch(/MissingFolderPlan|Some\(Local\)|base: None/);
  expect(document.body.textContent).toContain("C:/Reports/2027/01"); expect(button("Create folder…")).toBeDefined();
});
it("GROUP6 R2 draft errors keep their position and suggestion without debug diagnostics", () => {
  dispose = render(() => createComponent(DynamicDraftDetail, { prefix: "draft", side: { targetKind: "path" } as any,
    detail: { detail: { resolving: false, error: { kind: { DynamicTarget: { error: { kind: "invalid_template", offset: 8, problem: "wrong_case", token: "YYYY", suggestion: "{yyyy}" } } }, reason: 'InvalidTemplate { offset: 8, problem: WrongCase, token: Some("YYYY") }', action: null, target: null } } } as any,
    patch: vi.fn(), onShow: vi.fn(), onCancel: vi.fn() }), document.body.appendChild(document.createElement("div")));
  expect(document.body.textContent).toContain("Invalid template token YYYY. Use {yyyy}.");
  expect(document.body.textContent).toContain("UTF-8 byte 8"); expect(button("Show error position")).toBeDefined();
  expect(document.body.textContent).not.toMatch(/InvalidTemplate \{|Some\(/);
});
