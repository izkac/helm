/** @vitest-environment jsdom */
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { SettingsOverlay } from "./SettingsOverlay";

vi.mock("./GeneralSection", () => ({ GeneralSection: () => null }));

let dispose: (() => void) | undefined;

beforeEach(() => {
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value: () => {} });
});

afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});

function mount(svnInstalled: boolean) {
  const [git, setGit] = createSignal(true);
  const [svn, setSvn] = createSignal(false);
  const saveGit = vi.fn(async (enabled: boolean) => { setGit(enabled); });
  const saveSvn = vi.fn(async (enabled: boolean) => { setSvn(enabled); });
  dispose = render(() => createComponent(SettingsOverlay, {
    initialSection: "vcs",
    get gitSettings() { return { installed: true, enabled: git() }; },
    get svnSettings() { return { installed: svnInstalled, enabled: svn() }; },
    onGitSettingChange: saveGit,
    onSvnSettingChange: saveSvn,
    onDismissed: () => {},
    onCommandRegistryChange: () => {},
  }), document.body);
  return { saveGit, saveSvn };
}

function checkbox(vcs: string) {
  return document.querySelector<HTMLInputElement>(`input[type="checkbox"][data-testid="vcs-${vcs.toLowerCase()}"]`) ?? undefined;
}

it("shows the SVN option only when its client is installed", () => {
  mount(false);
  expect(checkbox("Git")).toBeDefined();
  expect(checkbox("SVN")).toBeUndefined();
});

it("toggles SVN and Git independently", async () => {
  const { saveGit, saveSvn } = mount(true);
  const git = checkbox("Git")!;
  const svn = checkbox("SVN")!;
  expect(git.checked).toBe(true);
  expect(svn).toBeDefined();
  expect(svn.checked).toBe(false);
  svn.click();
  expect(saveSvn).toHaveBeenCalledWith(true);
  expect(saveGit).not.toHaveBeenCalled();
  await vi.waitFor(() => expect(svn.disabled).toBe(false));
  expect(svn.checked).toBe(true);
  expect(git.checked).toBe(true);
  git.click();
  expect(saveGit).toHaveBeenCalledWith(false);
  expect(saveSvn).toHaveBeenCalledTimes(1);
  expect(svn.checked).toBe(true);
});
