/** @vitest-environment jsdom */
// Settings → Version control: one card per provider. A switch exists only when
// the tool is installed, a failed write rolls back and says how to fix it, and
// search lands on the card.
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";

import { VcsSection, vcsWriteError, type VcsSectionProps } from "./VcsSection";
import { searchSettings } from "./settingsSearch";

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.innerHTML = ""; });

async function settle() { for (let i = 0; i < 20; i++) await Promise.resolve(); }
function mount(props: VcsSectionProps) {
  const host = document.createElement("div");
  document.body.append(host);
  dispose = render(() => createComponent(VcsSection, props), host);
  return host;
}
const q = (host: HTMLElement, id: string) => host.querySelector<HTMLElement>(`[data-testid="${id}"]`);

it("shows a labelled Git switch, writes through the save tracker, and names where the view opens", async () => {
  const onGitChange = vi.fn(async () => {});
  const tracked = vi.fn();
  const host = mount({
    git: { installed: true, enabled: false },
    onGitChange,
    trackWrite: (write) => { tracked(); return write; },
  });
  const input = q(host, "vcs-git") as HTMLInputElement;
  expect(host.querySelector('label[for="vcs-git"]')?.textContent).toBe("Git integration");
  expect(q(host, "vcs-git-where")).toBeNull();
  input.click();
  await settle();
  expect(onGitChange).toHaveBeenCalledWith(true);
  expect(tracked).toHaveBeenCalledTimes(1);
  expect(q(host, "vcs-git-error")).toBeNull();
});

it("marks an enabled provider and tells the user where to open it", () => {
  const host = mount({ git: { installed: true, enabled: true } });
  expect(q(host, "vcs-git-card")!.classList.contains("vcs-card--on")).toBe(true);
  expect(q(host, "vcs-git-where")?.textContent).toBe("Open it from Tools › Version control › Git Changes");
});

it("explains a missing Git instead of offering a switch", () => {
  const host = mount({ git: { installed: false, enabled: false } });
  expect(q(host, "vcs-git")).toBeNull();
  expect(q(host, "vcs-git-missing")?.textContent).toBe("Not installed");
  expect(host.textContent).toContain("Install Git, then restart Quickthorn.");
  expect(host.textContent).toContain("No version control tools were found");
});

it("rolls the switch back and shows a fix when the write fails", async () => {
  const host = mount({
    git: { installed: true, enabled: false },
    onGitChange: async () => { throw new Error("Git is unavailable"); },
  });
  const input = q(host, "vcs-git") as HTMLInputElement;
  input.click();
  await settle();
  expect(input.checked).toBe(false);
  expect(input.getAttribute("aria-disabled")).toBeNull();
  expect(q(host, "vcs-git-error")?.textContent).toBe("Git is unavailable. Install Git, then restart Quickthorn.");
});

it("keeps core's reason for other failures", () => {
  expect(vcsWriteError({ label: "Git integration", install: "x" }, "another settings update is in progress"))
    .toBe("Couldn't save Git integration. another settings update is in progress");
});

it("says it is still checking until the Git settings query answers", () => {
  const host = mount({});
  expect(q(host, "vcs-git")).toBeNull();
  expect(host.textContent).toContain("Checking for Git…");
});

it("adds an SVN card with the TortoiseSVN hint only when the SVN slot is filled", () => {
  expect(q(mount({ git: { installed: true, enabled: false } }), "vcs-svn-card")).toBeNull();
  dispose?.();
  const host = mount({ git: { installed: true, enabled: false }, svn: { installed: false, enabled: false } });
  expect(q(host, "vcs-svn-missing")?.textContent).toBe("Not installed");
  expect(q(host, "vcs-svn")).toBeNull();
  expect(host.textContent).toContain("TortoiseSVN");
  expect(host.textContent).not.toContain("No version control tools were found");
});

it("search finds Git by its common names, and the card hands focus to the switch", () => {
  for (const text of ["git", "version control", "source control"]) {
    expect(searchSettings(text).map(entry => entry.id)).toContain("vcs.git");
  }
  const host = mount({ git: { installed: true, enabled: true } });
  host.querySelector<HTMLElement>('[data-setting-id="vcs.git"]')!.focus();
  expect(document.activeElement).toBe(q(host, "vcs-git"));
});

it.each([false, true])("writes a change from SVN enabled=%s through the save tracker", async enabled => {
  const onSvnChange = vi.fn(async () => {});
  const tracked = vi.fn();
  const host = mount({
    svn: { installed: true, enabled },
    onSvnChange,
    trackWrite: write => { tracked(); return write; },
  });
  const input = q(host, "vcs-svn") as HTMLInputElement;
  expect(input.checked).toBe(enabled);
  input.click();
  await settle();
  expect(onSvnChange).toHaveBeenCalledWith(!enabled);
  expect(tracked).toHaveBeenCalledTimes(1);
});

it("rolls back SVN when the write fails and points to the command-line tools", async () => {
  const host = mount({
    svn: { installed: true, enabled: false },
    onSvnChange: async () => { throw new Error("SVN is unavailable"); },
  });
  const input = q(host, "vcs-svn") as HTMLInputElement;
  input.click();
  await settle();
  expect(input.checked).toBe(false);
  expect(input.getAttribute("aria-disabled")).toBeNull();
  expect(q(host, "vcs-svn-error")?.textContent).toMatch(/SVN is unavailable.*TortoiseSVN/);
});

it("finds SVN by name and working-copy terms and focuses its switch", () => {
  for (const text of ["svn", "subversion", "tortoise", "tortoisesvn", "vcs.svn", "working copy"]) {
    expect(searchSettings(text).map(entry => entry.id)).toContain("vcs.svn");
  }
  const host = mount({ svn: { installed: true, enabled: true } });
  host.querySelector<HTMLElement>('[data-setting-id="vcs.svn"]')!.focus();
  expect(document.activeElement).toBe(q(host, "vcs-svn"));
});

it("renders Quick VCS actions toggle with reset-to-default and settingsSearch discoverability", async () => {
  for (const text of ["quick vcs", "tortoisegit", "vcs.quick_actions", "log", "history"]) {
    expect(searchSettings(text).map(entry => entry.id)).toContain("vcs.quick-actions");
  }
  const onQuickActionsChange = vi.fn(async () => {});
  const tracked = vi.fn();
  const host = mount({
    quickActions: {
      enabled: false,
      git_client_installed: true,
      svn_client_installed: false,
      git_unavailable_reason: null,
      svn_unavailable_reason: "Install TortoiseSVN to use SVN quick actions.",
    },
    onQuickActionsChange,
    trackWrite: write => { tracked(); return write; },
  });
  const toggle = q(host, "vcs-quick-actions") as HTMLInputElement;
  expect(toggle).not.toBeNull();
  expect(toggle.checked).toBe(false);
  expect(host.textContent).toContain("TortoiseGit");
  expect(host.textContent).toContain("Applies immediately.");

  const resetBtn = host.querySelector<HTMLButtonElement>('button[aria-label="Reset Quick VCS actions to default"]')!;
  expect(resetBtn).not.toBeNull();
  expect(resetBtn.disabled).toBe(false);
  resetBtn.click();
  await settle();
  expect(onQuickActionsChange).toHaveBeenCalledWith(true);
  expect(tracked).toHaveBeenCalledTimes(1);
});
