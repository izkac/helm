/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { projectContext, projectPlace, projectPickerFixture, settleProject } from "./projectPickerFixture";

const boundary = vi.hoisted(() => ({ query: vi.fn(), send: vi.fn() }));
vi.mock("../api", () => ({ query: boundary.query }));
vi.mock("../coreCommandBridge", () => ({ sendCoreCommand: boundary.send }));
vi.mock("../events", () => ({ onFavoritesInvalidated: async () => () => {}, onProjectPlacesChanged: async () => () => {} }));
const { HotlistOverlay } = await import("./HotlistOverlay");
let fixture: ReturnType<typeof projectPickerFixture>, dispose: (() => void) | undefined;
beforeEach(() => {
  fixture = projectPickerFixture(boundary);
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
  vi.stubGlobal("ResizeObserver", class { observe() {} disconnect() {} });
});
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.unstubAllGlobals(); });
async function mount() {
  const host = document.createElement("div"); document.body.append(host);
  dispose = render(() => createComponent(HotlistOverlay, { capture: Promise.resolve(projectContext), onConfirm: vi.fn(), onCancel: vi.fn() }), host);
  await settleProject();
}
async function showProject() { document.querySelector<HTMLButtonElement>('[data-view="project"]')!.click(); await settleProject(); }
const chips = () => [...document.querySelectorAll(".favorites-picker__sources button")].map(button => button.textContent);

it("renders the root section, keyboard details and relative project identity in the Project view only", async () => {
  await mount();
  expect(document.querySelector('[data-testid="favorites-section-project"]')).toBeNull();
  await showProject();
  const section = document.querySelector('[data-testid="favorites-section-project"]');
  expect(section?.textContent).toContain("quickthorn");
  const details = section?.querySelector("details");
  expect(details?.querySelector("summary")?.textContent).toContain("Project");
  expect(details?.textContent).toContain("/work/quickthorn");
  const option = document.querySelector('[id="folder-option-opaque-project-docs"]')!;
  expect(option.getAttribute("aria-label")).toContain("Project");
  expect(option.getAttribute("aria-label")).toContain(projectPlace.project!.relative_target);
  expect(option.textContent).toContain("Reference");
  expect(option.querySelector(".favorites-picker__line-path")?.textContent).toBe("docs");
  expect([...document.querySelectorAll('[role="option"]')].map(row => row.getAttribute("id"))).toEqual(["folder-option-opaque-project-docs"]);
  expect(chips()).toContain("Project");
});

it("a pending project shows no Project view, notice or reserved result rows", async () => {
  fixture.project.status = "pending"; fixture.rows = [fixture.rows[0]!];
  await mount();
  expect(document.querySelector('[data-testid="project-pending"]')).toBeNull();
  expect(chips()).not.toContain("Project");
  expect(document.querySelectorAll('[role="option"]')).toHaveLength(fixture.rows.length);
  expect(document.querySelector('[data-testid="favorites-section-project"]')).toBeNull();
});

it("invalid projects expose one warning disclosure with safe diagnostics and Show places file", async () => {
  fixture.project.status = "invalid"; fixture.rows = [fixture.rows[0]!];
  fixture.project.diagnostics = [{ field: "target", line: 5, index: 0, message: "<script>bad target</script>" }];
  await mount();
  expect(document.querySelector('[data-view="project"]')?.textContent).toContain("Invalid");
  expect(document.querySelector('[data-testid="project-warning"]')).toBeNull();
  expect(document.querySelectorAll('[role="option"]')).toHaveLength(fixture.rows.length);
  await showProject();
  const warning = document.querySelector('[data-testid="project-warning"]');
  expect(warning?.querySelector("summary")?.textContent).toContain("Project places");
  expect(warning?.textContent).toContain("line 5");
  expect(warning?.textContent).toContain("<script>bad target</script>");
  expect(warning?.querySelector("script")).toBeNull();
  expect(warning?.querySelector("button")?.textContent).toBe("Show places file");
  expect(document.querySelectorAll('[data-testid="project-warning"]')).toHaveLength(1);
});

it.each(["disabled", "not_applicable", "none", "unavailable"] as const)("does not expose a Project filter for %s", async status => {
  fixture.project.status = status; fixture.rows = [fixture.rows[0]!]; await mount();
  expect(chips()).not.toContain("Project");
});
