/** @vitest-environment jsdom */
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CommandInfo } from "../generated/api";
import { PALETTE_DEFAULT_PAGE_STEP, recordPaletteUse, resetPaletteRecent } from "./palette";
import { PaletteOverlay } from "./PaletteOverlay";

const { queryMock } = vi.hoisted(() => ({ queryMock: vi.fn() }));
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));

let dispose: (() => void) | undefined;
let scrollIntoViewSpy: ReturnType<typeof vi.fn>;

function makeCommands(count: number): CommandInfo[] {
  return Array.from({ length: count }, (_, i) => ({
    id: `cmd.item_${i}`,
    title: `Command Item ${i}`,
    category: i % 2 === 0 ? "Navigation" : "File",
    description: i === 0 ? "Runs the first command" : null,
    bindings: i === 0 ? ["Backspace", "Ctrl+PgUp"] : i % 3 === 0 ? [] : [`Ctrl+${i}`],
    args_schema: {},
  }));
}

function mountPalette(
  props: Partial<Parameters<typeof PaletteOverlay>[0]> = {},
) {
  const onConfirm = vi.fn();
  const onCancel = vi.fn();
  dispose = render(
    () =>
      createComponent(PaletteOverlay, {
        onConfirm,
        onCancel,
        ...props,
      }),
    document.body,
  );
  return { onConfirm, onCancel };
}

function dialog(): HTMLDialogElement {
  const el = document.querySelector<HTMLDialogElement>('dialog[aria-label="Command palette"]');
  expect(el).not.toBeNull();
  return el!;
}

function input(): HTMLInputElement {
  const el = dialog().querySelector<HTMLInputElement>("input");
  expect(el).not.toBeNull();
  return el!;
}

function body(): HTMLDivElement {
  const el = dialog().querySelector<HTMLDivElement>(".palette-overlay__body");
  expect(el).not.toBeNull();
  return el!;
}

function rows(): HTMLLIElement[] {
  return [...dialog().querySelectorAll<HTMLLIElement>(".shell-overlay__row")];
}

function activeIndex(): number {
  return rows().findIndex((row) => row.classList.contains("shell-overlay__row--active"));
}

function pressKey(
  target: HTMLElement,
  key: string,
  init: KeyboardEventInit = {},
): KeyboardEvent {
  const event = new KeyboardEvent("keydown", {
    key,
    bubbles: true,
    cancelable: true,
    ...init,
  });
  target.dispatchEvent(event);
  return event;
}

beforeEach(() => {
  resetPaletteRecent();
  queryMock.mockReset();
  scrollIntoViewSpy = vi.fn();
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", {
    configurable: true,
    value: function (this: HTMLDialogElement) {
      this.setAttribute("open", "");
    },
  });
  Object.defineProperty(HTMLDialogElement.prototype, "close", {
    configurable: true,
    value: function (this: HTMLDialogElement) {
      this.removeAttribute("open");
      this.dispatchEvent(new Event("close"));
    },
  });
  Element.prototype.scrollIntoView = scrollIntoViewSpy as unknown as typeof Element.prototype.scrollIntoView;
});

afterEach(() => {
  dispose?.();
  dispose = undefined;
  document.body.replaceChildren();
});

describe("PaletteOverlay keyboard navigation and scrolling", () => {
  it("scrolls the highlighted command into view on ArrowDown and ArrowUp", async () => {
    const items = makeCommands(20);
    queryMock.mockResolvedValue({ Commands: items });

    mountPalette();
    await vi.waitFor(() => expect(rows()).toHaveLength(20));
    scrollIntoViewSpy.mockClear();

    const field = input();
    pressKey(field, "ArrowDown");
    expect(activeIndex()).toBe(1);
    expect(field.getAttribute("aria-activedescendant")).toBe(rows()[1]!.id);
    expect(scrollIntoViewSpy).toHaveBeenCalledWith({ block: "nearest" });
    expect(scrollIntoViewSpy.mock.instances.at(-1)).toBe(rows()[1]);

    pressKey(field, "ArrowDown");
    expect(activeIndex()).toBe(2);
    expect(scrollIntoViewSpy.mock.instances.at(-1)).toBe(rows()[2]);

    // Going back to the first row resets scrollTop to 0 and scrolls row 0 into view.
    body().scrollTop = 180;
    pressKey(field, "ArrowUp");
    pressKey(field, "ArrowUp");
    expect(activeIndex()).toBe(0);
    expect(body().scrollTop).toBe(0);
    expect(scrollIntoViewSpy.mock.instances.at(-1)).toBe(rows()[0]);

    // Even when already at row 0 after scrolling away with the wheel, ArrowUp brings row 0 back.
    scrollIntoViewSpy.mockClear();
    body().scrollTop = 240;
    pressKey(field, "ArrowUp");
    expect(activeIndex()).toBe(0);
    expect(body().scrollTop).toBe(0);
    expect(scrollIntoViewSpy.mock.instances.at(-1)).toBe(rows()[0]);
  });

  it("jumps by the measured viewport page step on PageDown and PageUp and scrolls into view", async () => {
    const items = makeCommands(25);
    queryMock.mockResolvedValue({ Commands: items });

    mountPalette();
    await vi.waitFor(() => expect(rows()).toHaveLength(25));

    // Viewport 400px with 50px row pitch fits 8 rows → page step = 7 (1 overlap row).
    Object.defineProperty(body(), "clientHeight", { configurable: true, value: 400 });
    rows().forEach((row, index) => {
      Object.defineProperty(row, "offsetTop", { configurable: true, value: index * 50 });
      Object.defineProperty(row, "offsetHeight", { configurable: true, value: 48 });
    });
    scrollIntoViewSpy.mockClear();

    const field = input();
    const down1 = pressKey(field, "PageDown");
    expect(down1.defaultPrevented).toBe(true);
    expect(activeIndex()).toBe(7);
    expect(scrollIntoViewSpy.mock.instances.at(-1)).toBe(rows()[7]);

    pressKey(field, "PageDown");
    expect(activeIndex()).toBe(14);
    expect(scrollIntoViewSpy.mock.instances.at(-1)).toBe(rows()[14]);

    pressKey(field, "PageDown");
    expect(activeIndex()).toBe(21);
    pressKey(field, "PageDown");
    expect(activeIndex()).toBe(24);

    const up1 = pressKey(field, "PageUp");
    expect(up1.defaultPrevented).toBe(true);
    expect(activeIndex()).toBe(17);
    expect(scrollIntoViewSpy.mock.instances.at(-1)).toBe(rows()[17]);
  });

  it("falls back to the default page step when layout height is zero", async () => {
    const items = makeCommands(25);
    queryMock.mockResolvedValue({ Commands: items });

    mountPalette();
    await vi.waitFor(() => expect(rows()).toHaveLength(25));

    pressKey(input(), "PageDown");
    expect(activeIndex()).toBe(PALETTE_DEFAULT_PAGE_STEP);
  });

  it("supports Home/End when filter is empty, and Ctrl+Home/Ctrl+End while typing", async () => {
    const items = makeCommands(15);
    queryMock.mockResolvedValue({ Commands: items });

    mountPalette();
    await vi.waitFor(() => expect(rows()).toHaveLength(15));

    const field = input();
    const endEmpty = pressKey(field, "End");
    expect(endEmpty.defaultPrevented).toBe(true);
    expect(activeIndex()).toBe(14);

    const homeEmpty = pressKey(field, "Home");
    expect(homeEmpty.defaultPrevented).toBe(true);
    expect(activeIndex()).toBe(0);

    // Type a filter — plain End must stay with the text input caret.
    field.value = "Command";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.waitFor(() => expect(queryMock).toHaveBeenLastCalledWith({ Commands: { query: "Command" } }));

    const endTyping = pressKey(field, "End");
    expect(endTyping.defaultPrevented).toBe(false);
    expect(activeIndex()).toBe(0);

    // Ctrl+End jumps the list even while typing.
    const ctrlEnd = pressKey(field, "End", { ctrlKey: true });
    expect(ctrlEnd.defaultPrevented).toBe(true);
    expect(activeIndex()).toBe(14);
  });
});

describe("PaletteOverlay presentation, registry contract, and controls", () => {
  it("preserves e2e registry selectors, renders keycap chips, recent badge, and match highlights", async () => {
    const items = makeCommands(4);
    recordPaletteUse("cmd.item_2");
    queryMock.mockImplementation(async ({ Commands }: { Commands: { query: string | null } }) => {
      if (Commands.query === "Item 0") return { Commands: [items[0]!] };
      return { Commands: items };
    });

    mountPalette();
    await vi.waitFor(() => expect(rows()).toHaveLength(4));

    // Recent command is lifted to row 0 and carries the Recent pill without altering category/title text.
    const first = rows()[0]!;
    expect(first.querySelector(".shell-overlay__row-title")?.textContent?.trim()).toBe("Command Item 2");
    expect(first.querySelector(".palette-overlay__recent")?.textContent?.trim()).toBe("Recent");
    expect(first.querySelector(".shell-overlay__row-category")?.textContent?.trim()).toBe(
      first.getAttribute("data-command-category"),
    );

    // Multi-binding command renders individual <kbd> chips while keeping comma-separated textContent.
    const multiRow = rows().find(
      (r) => r.querySelector(".shell-overlay__row-title")?.textContent?.trim() === "Command Item 0",
    )!;
    expect(multiRow.querySelectorAll("kbd.palette-overlay__kbd")).toHaveLength(2);
    expect(multiRow.querySelector(".shell-overlay__row-meta")?.textContent?.trim()).toBe(
      "Backspace, Ctrl+PgUp",
    );
    expect(multiRow.querySelector(".palette-overlay__row-desc")?.textContent?.trim()).toBe(
      "Runs the first command",
    );

    // Unbound command keeps "unbound" textContent.
    const unboundRow = rows().find(
      (r) => r.querySelector(".shell-overlay__row-title")?.textContent?.trim() === "Command Item 3",
    )!;
    expect(unboundRow.querySelector(".shell-overlay__row-meta")?.textContent?.trim()).toBe("unbound");

    // Typing a filter highlights the matching substring while keeping exact title textContent.
    const field = input();
    field.value = "Item 0";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.waitFor(() => expect(rows()).toHaveLength(1));

    const filteredRow = rows()[0]!;
    expect(filteredRow.querySelector(".shell-overlay__row-title")?.textContent?.trim()).toBe("Command Item 0");
    expect(
      [...filteredRow.querySelectorAll("mark.palette-overlay__match")].map((el) => el.textContent),
    ).toEqual(["Item", "0"]);
    expect(dialog().querySelector(".palette-overlay__count")?.textContent?.trim()).toBe("1 of 4");

    // Clear button resets filter, restores full count, and refocuses the input.
    const clearBtn = dialog().querySelector<HTMLButtonElement>('button[aria-label="Clear filter"]')!;
    clearBtn.click();
    await vi.waitFor(() => expect(rows()).toHaveLength(4));
    expect(field.value).toBe("");
    expect(document.activeElement).toBe(field);
  });

  it("lets focused buttons handle Enter instead of confirming, and disables Run when empty", async () => {
    queryMock.mockImplementation(async ({ Commands }: { Commands: { query: string | null } }) => {
      if (Commands.query === "nothing") return { Commands: [] };
      return { Commands: makeCommands(2) };
    });

    const { onConfirm, onCancel } = mountPalette();
    await vi.waitFor(() => expect(rows()).toHaveLength(2));

    // Pressing Enter on Cancel must not be intercepted into confirm().
    const cancelBtn = [...dialog().querySelectorAll<HTMLButtonElement>("button")].find(
      (btn) => btn.textContent?.trim() === "Cancel",
    )!;
    const enterOnCancel = pressKey(cancelBtn, "Enter");
    expect(enterOnCancel.defaultPrevented).toBe(false);
    expect(onConfirm).not.toHaveBeenCalled();

    // Empty results disable Run and render a Clear filter recovery action.
    const field = input();
    field.value = "nothing";
    field.dispatchEvent(new Event("input", { bubbles: true }));
    await vi.waitFor(() =>
      expect(dialog().querySelector(".palette-overlay__empty-title")?.textContent).toBe(
        "No matching commands",
      ),
    );
    const runBtn = [...dialog().querySelectorAll<HTMLButtonElement>("button")].find(
      (btn) => btn.textContent?.trim() === "Run",
    )!;
    expect(runBtn.disabled).toBe(true);

    cancelBtn.click();
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it("keeps unavailable VCS quick-action commands visible as disabled with a setup hint", async () => {
    const items: CommandInfo[] = [
      {
        id: "vcs.git.commit",
        title: "Git: Commit…",
        category: "File",
        description: "Opens the installed external Git GUI client to commit the chosen items.",
        bindings: [],
        args_schema: {},
      },
    ];
    queryMock.mockResolvedValue({ Commands: items });

    const { onConfirm } = mountPalette({
      disabledReason: (cmd) =>
        cmd.id.startsWith("vcs.git.") ? "Install TortoiseGit to use Git quick actions." : undefined,
    });
    await vi.waitFor(() => expect(rows()).toHaveLength(1));

    const row = rows()[0]!;
    expect(row.getAttribute("aria-disabled")).toBe("true");
    expect(row.textContent).toContain("Install TortoiseGit");

    row.click();
    pressKey(input(), "Enter");
    expect(onConfirm).not.toHaveBeenCalled();
  });

  it("waits for the typed text's own list before Enter runs a command", async () => {
    const [first, wanted] = makeCommands(2);
    let answer!: (value: unknown) => void;
    queryMock.mockResolvedValueOnce({ Commands: [first, wanted] });
    queryMock.mockImplementationOnce(() => new Promise((resolve) => { answer = resolve; }));

    const { onConfirm } = mountPalette();
    await vi.waitFor(() => expect(rows()).toHaveLength(2));
    const type = (text: string) => {
      input().value = text;
      input().dispatchEvent(new InputEvent("input", { bubbles: true }));
    };
    type("Item 1");
    pressKey(input(), "Enter");
    expect(onConfirm, "the old top row is not what was typed").not.toHaveBeenCalled();

    answer({ Commands: [wanted] });
    await vi.waitFor(() => expect(onConfirm).toHaveBeenCalledWith(wanted!.id));
    expect(onConfirm).toHaveBeenCalledTimes(1);
  });
});
