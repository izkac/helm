/** @vitest-environment jsdom */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { createComponent, createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, expect, it, vi } from "vitest";

import { VcsSection } from "./VcsSection";
import { searchSettings } from "./settingsSearch";

const styles = readFileSync(resolve(process.cwd(), "src/styles/base.css"), "utf8");

let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
});

function mount(
  enabled: boolean,
  dimIgnored = false,
  change: (enabled: boolean) => Promise<void> = vi.fn(async () => {}),
) {
  const host = document.createElement("div");
  document.body.append(host);
  const tracked = vi.fn();
  const [dim, setDim] = createSignal(dimIgnored);
  const props = {
    get git() { return { installed: true, enabled, dim_ignored: dim() }; },
    async onGitDimIgnoredChange(value: boolean) {
      await change(value);
      setDim(value);
    },
    trackWrite: <A extends unknown[], R>(write: (...args: A) => Promise<R>) => {
      tracked();
      return write;
    },
  };
  dispose = render(() => createComponent(VcsSection, props), host);
  const row = host.querySelector<HTMLElement>('[data-setting-id="vcs.git-dim-ignored"]');
  const input = row?.querySelector<HTMLInputElement>("input[type=checkbox]");
  return { host, row, input, change, tracked };
}

it("places a labelled, disabled setting and its preview inside the Git card while Git is off", () => {
  const { host, row, input } = mount(false, true);
  expect(host.querySelector('[data-setting-id="vcs.git"]')?.contains(row ?? null)).toBe(true);
  expect(input?.labels?.[0]?.textContent?.trim()).toBe("Dim ignored files");
  expect(input?.disabled).toBe(true);
  expect(row?.textContent).toContain("Needs Git integration.");
  const preview = row?.querySelector("[aria-label='Dim ignored files preview']");
  const rows = [...(preview?.querySelectorAll("li") ?? [])];
  expect(rows.map(item => item.textContent?.trim())).toEqual([
    expect.stringContaining("Tracked"),
    expect.stringContaining("Ignored"),
  ]);
  expect(rows[0]?.querySelector(".vcs-card__preview-name--ignored")).toBeNull();
  expect(rows[1]?.querySelector(".vcs-card__preview-name--ignored")).not.toBeNull();
  const ignoredRule = styles.match(/\.vcs-card__preview-name--ignored\s*\{([^}]+)\}/)?.[1];
  expect(ignoredRule).toMatch(/color:\s*var\(--text-secondary\)/);
  expect(ignoredRule).not.toMatch(/opacity/);
});

it("focuses the enabled switch and saves its new value through the tracker", async () => {
  const { row, input, change, tracked } = mount(true);
  expect(input?.checked).toBe(false);
  row?.focus();
  expect(document.activeElement).toBe(input);
  input?.click();
  await vi.waitFor(() => expect(change).toHaveBeenCalledWith(true));
  expect(tracked).toHaveBeenCalledTimes(1);
  expect(input?.checked).toBe(true);
});

it("restores the saved value and shows a reason if the write fails", async () => {
  const reject = vi.fn(async () => { throw new Error("Needs Git integration."); });
  const { row, input } = mount(true, false, reject);
  input?.click();
  await vi.waitFor(() => expect(row?.querySelector("[role=alert]")?.textContent)
    .toContain("Needs Git integration."));
  expect(input?.checked).toBe(false);
});

it.each(["dim ignored", "gitignore", "vcs.git_dim_ignored"])("finds the setting for %s", (term) => {
  expect(searchSettings(term)).toContainEqual(expect.objectContaining({
    id: "vcs.git-dim-ignored",
    label: "Dim ignored files",
    section: "vcs",
  }));
});

it("switches status badge position between right and left and supports Reset to default", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  const [position, setPosition] = createSignal<"right" | "left">("right");
  const change = vi.fn(async (next: "right" | "left") => { setPosition(next); });
  dispose = render(() => createComponent(VcsSection, {
    get git() { return { installed: true, enabled: true, dim_ignored: false, badge_position: position() }; },
    onVcsBadgePositionChange: change,
  }), host);

  const card = host.querySelector<HTMLElement>('[data-setting-id="vcs.badge-position"]')!;
  const rightRadio = card.querySelector<HTMLInputElement>('input[value="right"]')!;
  const leftRadio = card.querySelector<HTMLInputElement>('input[value="left"]')!;
  const reset = card.querySelector<HTMLButtonElement>("button.settings-reset-btn")!;

  expect(rightRadio.checked).toBe(true);
  expect(reset.disabled).toBe(true);

  leftRadio.click();
  await vi.waitFor(() => expect(change).toHaveBeenCalledWith("left"));
  expect(leftRadio.checked).toBe(true);
  expect(reset.disabled).toBe(false);

  reset.click();
  await vi.waitFor(() => expect(change).toHaveBeenCalledWith("right"));
  expect(rightRadio.checked).toBe(true);
  expect(reset.disabled).toBe(true);

  expect(searchSettings("badge position")).toContainEqual(expect.objectContaining({
    id: "vcs.badge-position",
    section: "vcs",
  }));
});
