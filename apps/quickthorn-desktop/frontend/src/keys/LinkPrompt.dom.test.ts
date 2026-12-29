/** @vitest-environment jsdom */
import { expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { LinkPrompt } from "./LinkPrompt";

it.each([true, false])("keeps the explicit junction choice even when availability is %s", async available => {
  const host = document.createElement("div");
  document.body.append(host);
  const submit = vi.fn(async () => {});
  const dispose = render(() => createComponent(LinkPrompt, {
    initialKind: "junction", cancel: vi.fn(), submit,
    load: async () => ({
      name: "source", destination: "/other", count: 1, checked_items: 1, preferred: "symlink",
      symlink: { status: "available" }, hardlink: { status: "unavailable", reason: "Folder" },
      junction: available ? { status: "available" } : { status: "unavailable", reason: "Local folders only" },
    }),
  }), host);
  try {
    await vi.waitFor(() => expect(host.textContent).toContain("Junction"));
    expect(host.querySelectorAll<HTMLInputElement>("input[type=radio]")[2]?.checked).toBe(true);
    const create = host.querySelector<HTMLButtonElement>(".name-prompt__btn--primary")!;
    expect(create.disabled).toBe(!available);
    create.click();
    if (available) expect(submit).toHaveBeenCalledWith({ name: "source", kind: "junction" });
    else expect(submit).not.toHaveBeenCalled();
  } finally { dispose(); host.remove(); }
});

it("previews relative text, explains disabled choices and submits the edited link name", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  const submit = vi.fn(async () => {});
  const dispose = render(() => createComponent(LinkPrompt, { cancel: () => {}, submit,
    load: async () => ({
      name: "source", destination: "/out", count: 1, checked_items: 1,
      absolute: "/source", relative: "../source", preferred: "symlink",
      symlink: { status: "available" }, hardlink: { status: "available" },
      junction: { status: "unavailable", reason: "Windows only" }
    }) }), host);
  try {
    await vi.waitFor(() => expect(host.textContent).toContain("Windows only"));
    expect(host.textContent).toContain("/out/source");
    expect(host.textContent).toContain("Points to");
    expect(host.textContent).toContain("/source");
    expect(host.querySelectorAll<HTMLInputElement>("input[type=radio]")[2]?.disabled).toBe(true);
    host.querySelector<HTMLInputElement>("input[type=checkbox]")!.click();
    expect(host.textContent).toContain("../source");
    const name = host.querySelector<HTMLInputElement>(".name-prompt__input")!;
    name.value = "alias";
    name.dispatchEvent(new Event("input", { bubbles: true }));
    expect(host.textContent).toContain("/out/alias");
    expect(host.textContent).not.toContain("/out/source");
    host.querySelector<HTMLButtonElement>(".name-prompt__btn--primary")!.click();
    expect(submit).toHaveBeenCalledWith({ name: "alias", kind: "symlink", target_form: "relative" });
  } finally {
    dispose();
    host.remove();
  }
});

it("prevents a partially compatible batch from being submitted silently", async () => {
  const host = document.createElement("div");
  const submit = vi.fn(async () => {});
  const dispose = render(() => createComponent(LinkPrompt, { cancel: () => {}, submit,
    load: async () => ({
      destination: "/other", count: 2, checked_items: 2, preferred: "symlink",
      symlink: { status: "unavailable", reason: "Privilege required" },
      hardlink: { status: "partial", incompatible_count: 1 },
      junction: { status: "partial", incompatible_count: 1 }
    }) }), host);
  try {
    await vi.waitFor(() => expect(host.textContent).toContain("2 targets selected"));
    expect(host.textContent).toContain("change the selection");
    expect(host.querySelector<HTMLButtonElement>(".name-prompt__btn--primary")?.disabled).toBe(true);
    expect(submit).not.toHaveBeenCalled();
  } finally { dispose(); }
});
