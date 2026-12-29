/** @vitest-environment jsdom */
import { readFileSync } from "node:fs";
import { URL as NodeURL } from "node:url";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { applyIcons, fileRole, iconDefaults, icons, parsePack, roleColors, type IconOptions } from "../icons/iconSets";
import { IconSettings } from "./IconSettings";

const io = vi.hoisted(() => ({ query: vi.fn(), dispatch: vi.fn() }));
vi.mock("../api", () => ({ query: io.query }));
vi.mock("../coreCommandGateway", () => ({ dispatch: io.dispatch }));
let dispose: () => void;
let stored: IconOptions;
const settle = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); };
const find = <T extends HTMLElement>(selector: string) => document.querySelector<T>(selector)!;
function choose(index: number, value: string) {
  const select = document.querySelectorAll("select")[index]!;
  select.value = value;
  select.dispatchEvent(new Event("change", { bubbles: true }));
}
function click(label: string) {
  [...document.querySelectorAll("button")].find(b => b.textContent === label)!.click();
}

beforeEach(async () => {
  stored = { ...iconDefaults };
  io.query.mockReset().mockImplementation(async () => ({ Settings: { ui: stored } }));
  io.dispatch.mockReset().mockImplementation(async ({ UpdateSettings }: { UpdateSettings: IconOptions }) => {
    stored = { ...stored, ...UpdateSettings };
  });
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(IconSettings, {}), host);
  await settle();
});
afterEach(() => {
  dispose();
  document.body.replaceChildren();
  applyIcons(iconDefaults);
});

it("previews file and toolbar sets independently, then applies or resets them", async () => {
  expect([...document.querySelectorAll("select")].map(s => s.value)).toEqual(["outline", "outline"]);
  choose(0, "prism");
  expect(find("[data-icon-role=folder]").dataset.iconSet).toBe("prism");
  expect(find("[data-toolbar-set]").dataset.toolbarSet).toBe("outline");
  choose(1, "solid");
  expect(find("[data-toolbar-set]").dataset.toolbarSet).toBe("solid");
  expect(io.dispatch).not.toHaveBeenCalled();
  const color = find<HTMLInputElement>("input[type=color]");
  color.value = "#2080ef";
  color.dispatchEvent(new Event("input", { bubbles: true }));
  find<HTMLInputElement>("input[type=checkbox]").click();
  expect(icons()).toEqual(iconDefaults);
  click("Apply icons"); await settle();
  expect(icons()).toEqual({ ...iconDefaults, file_icon_set: "prism", toolbar_icon_set: "solid",
    folder_color: "#2080ef", native_app_icons: false });
  choose(1, "system");
  click("Cancel");
  expect(find("[data-toolbar-set]").dataset.toolbarSet).toBe("solid");
  click("Reset to Outline"); click("Apply icons"); await settle();
  expect(icons()).toEqual(iconDefaults);
});

it.each([["linea", "offset"], ["offset", "linea"]])("uses built-in %s files with the %s toolbar without importing", async (files, toolbar) => {
  const pack = parsePack(readFileSync(new NodeURL(`../../../../../docs/examples/${files}-icons.json`, import.meta.url), "utf8"));
  choose(0, files);
  choose(1, toolbar);
  expect(find("[data-icon-role=pdf] path").getAttribute("d")).toBe(pack.pdf);
  expect(find("[data-toolbar-set]").dataset.toolbarSet).toBe(toolbar);
  expect(icons()).toEqual(iconDefaults);
  click("Apply icons"); await settle();
  expect(icons()).toEqual({ ...iconDefaults, file_icon_set: files, toolbar_icon_set: toolbar });
});

it("keeps an unsaved draft and the previous live set on write failure", async () => {
  io.dispatch.mockRejectedValueOnce(new Error("Cannot save"));
  choose(0, "solid");
  click("Apply icons"); await settle();
  expect(find("[role=alert]").textContent).toContain("Cannot save");
  expect(icons()).toEqual(iconDefaults);
  expect(find<HTMLSelectElement>("select").value).toBe("solid");
});

it("imports path data, previews fallback roles and removes the pack", async () => {
  const input = find<HTMLInputElement>("input[type=file]");
  const pack = { folder: "M 6 14 H 26 L 34 22 H 58 V 52 H 6 Z" };
  Object.defineProperty(input, "files", { value: [{ size: 60, text: async () => JSON.stringify(pack) }] });
  input.dispatchEvent(new Event("change")); await settle();
  expect(find<HTMLSelectElement>("select").value).toBe("imported");
  expect(find("[data-icon-role=folder] path").getAttribute("d")).toBe(pack.folder);
  expect(find("[data-icon-role=image] path")).toBeTruthy();
  click("Apply icons"); await settle();
  expect(icons().icon_pack).toEqual(pack);
  click("Remove pack"); click("Apply icons"); await settle();
  expect(icons()).toEqual(iconDefaults);
});

it.each(["line", "linea", "offset"])("previews all roles in the %s icon pack", (name) => {
  const sample = readFileSync(new NodeURL(`../../../../../docs/examples/${name}-icons.json`, import.meta.url), "utf8");
  expect(Object.keys(parsePack(sample)).sort()).toEqual(Object.keys(roleColors).sort());
});

it("rejects unknown roles, malformed, oversized or non-geometry SVG before preview", () => {
  for (const data of [null, [], {}, { constructor: "M 0 0 L 10 10" }, { image: 3 },
    { file: "M 1 1 L 2" }, { file: "M 1 1 Z" }, { folder: "M 4 5 L 7 65" },
    { pdf: "<svg/>" }, { code: "M 0 1 H 8 ".repeat(110) }]) {
    expect(() => parsePack(JSON.stringify(data))).toThrow();
  }
  expect(fileRole("png")).toBe("image");
  expect(fileRole("/directory")).toBe("folder");
  expect(fileRole("/name/README")).toBe("file");
});
