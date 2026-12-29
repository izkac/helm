import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const component = readFileSync(new URL("./Toolbar.tsx", import.meta.url), "utf8");

/**
 * The toolbar's Settings menu must be dismissable and must not strand focus.
 *
 * Both were raised by the group-02a review, routed to group 3, and found still
 * unaddressed by the final integration review: only Escape closed the menu, so
 * a click on a pane left it floating over the listing, and closing it dropped
 * focus to `<body>` because the focused menu item was unmounted.
 *
 * This is a source assertion because the shell has no DOM-render unit harness
 * (the same reason `toolbarOverlayAccess.source.test.ts` exists). Each case
 * below names the specific wiring, so removing any one of them fails here
 * rather than silently regressing to Escape-only.
 */
describe("the toolbar Settings menu dismisses and returns focus", () => {
  it("closes on a click outside itself, not only on Escape", () => {
    expect(component).toMatch(/function onDocumentPointerDown\(/);
    expect(component).toMatch(/document\.addEventListener\("pointerdown", onDocumentPointerDown, true\)/);
    // Inside the menu must NOT dismiss — a click on a menu item is a choice.
    expect(component).toMatch(/menuRef\?\.contains\(target\)/);
  });

  it("listens in the capture phase, so the trigger cannot reopen what it closed", () => {
    // A bubble-phase document listener fires after the trigger's own click
    // handler, closing and then reopening the menu in one gesture. Every
    // add/remove must pass `true`.
    const listenerCalls = component.match(/document\.(add|remove)EventListener\([^)]*\)/g) ?? [];
    expect(listenerCalls.length).toBeGreaterThan(0);
    for (const call of listenerCalls) {
      expect(call, `${call} must be capture-phase`).toMatch(/,\s*true\)$/);
    }
  });

  it("registers the listener only while the menu is open, and unregisters on cleanup", () => {
    // A permanently bound document listener on a component that renders once
    // per window is a leak and a surprise for every unrelated click.
    //
    // The removal has to live in `closeMenu`, which is the ONE path every
    // close goes through — Escape, choosing an item, and the trigger's own
    // second click. An earlier version removed it only in `toggleMenu`'s else
    // branch, so the listener outlived every Escape; this test passed anyway,
    // because it only asked whether a `removeEventListener` call existed
    // somewhere in the file. The round-2 final review caught that. Assert the
    // call is inside `closeMenu`'s body, so the leak fails here.
    const closeMenuBody = /function closeMenu\(restoreFocus: boolean\) \{([\s\S]*?)\n  \}/.exec(component);
    expect(closeMenuBody, "Toolbar.tsx has no closeMenu function").not.toBeNull();
    expect(
      closeMenuBody![1]!,
      "closeMenu must drop the document listener — it is the one path every close takes",
    ).toMatch(/removeEventListener\("pointerdown", onDocumentPointerDown, true\)/);
    expect(component).toMatch(/onCleanup\(\(\) => document\.removeEventListener\(/);
    expect(component).toMatch(/import \{[^}]*\bonCleanup\b[^}]*\} from "solid-js"/);
  });

  it("returns focus to the trigger when the menu closes by keyboard or by choosing an item", () => {
    // Escape and activating an item both close it while focus is INSIDE the
    // menu, so both must restore. An outside click must not — the pointer has
    // already moved the user somewhere deliberately.
    expect(component).toMatch(/function closeMenu\(restoreFocus: boolean\)/);
    expect(component).toMatch(/if \(restoreFocus\) triggerRef\?\.focus\(\)/);
    expect(component).toMatch(/event\.key === "Escape"[\s\S]{0,120}closeMenu\(true\)/);
    expect(component).toMatch(/function activate\(id: string\) \{\s*closeMenu\(true\);/);
    expect(component).toMatch(/closeMenu\(false\);\s*\}\s*\n\s*function toggleMenu/);
  });

  it("every toolbar control carries a stable test hook", () => {
    // The sweep the earlier comments promised. Asserted as a count against the
    // buttons actually rendered, so adding a control without a hook fails.
    const rendered = (component.match(/<(NavButton|GroupButton)\b/g) ?? []).length;
    const hooked = (component.match(/\btestId=/g) ?? []).length;
    expect(rendered).toBeGreaterThan(0);
    expect(hooked, "a NavButton/GroupButton is missing its testId").toBe(rendered);
    // The Settings trigger is a plain button, hooked separately.
    expect(component).toMatch(/data-testid=\{TOOLBAR_MENU_TEST_ID\}/);
    // And the prop is required, so the type system catches the next one.
    expect(component).toMatch(/\/\*\* Stable test hook\. Every toolbar control carries one\. \*\/\s*\n\s*testId: string;/);
  });
});
