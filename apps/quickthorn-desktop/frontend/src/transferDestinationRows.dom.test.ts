/** @vitest-environment jsdom */
import { afterEach, beforeEach, expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { destinationFixture, favorite, settle, windowFor } from "./transferDestinationFixture";

let fixture: ReturnType<typeof destinationFixture>;
beforeEach(() => {
  HTMLDialogElement.prototype.showModal = function () { this.open = true; };
  HTMLDialogElement.prototype.close = function () { this.open = false; this.dispatchEvent(new Event("close")); };
});
afterEach(() => { fixture?.dispose(); document.body.replaceChildren(); });

it("5.2 exposes a combobox with an owned list, active descendant, and live bounded result count", async () => {
  const rows = Array.from({ length: 20 }, (_, i) => favorite(`archive-${i}`));
  const total = rows.length + 7;
  fixture = destinationFixture({ search: async args => ({ ...windowFor(args, rows), total, more: true }) });
  await fixture.open(); expect(fixture.input().getAttribute("role")).toBe("combobox");
  expect(fixture.input().getAttribute("aria-expanded")).toBe("false");
  await fixture.edit("archive");
  const list = fixture.host.querySelector('[role="listbox"]')!;
  expect(fixture.input().getAttribute("aria-autocomplete")).toBe("list");
  expect(fixture.input().getAttribute("aria-controls")).toBe(list.id);
  expect(fixture.input().getAttribute("aria-expanded")).toBe("true");
  expect(fixture.input().hasAttribute("aria-activedescendant")).toBe(false);
  expect(list.querySelectorAll('[role="option"]')).toHaveLength(rows.length);
  const search = fixture.query.mock.calls.map(([q]) => typeof q !== "string" && "FolderSearch" in q ? q.FolderSearch.query : undefined).find(Boolean)!;
  expect(search).toMatchObject({ text: "archive", source: "favorites", mode: "destination", offset: 0, len: rows.length });
  const announcement = fixture.host.querySelector('[aria-live="polite"][data-destination-results]')!;
  expect(announcement.textContent).toContain(`${rows.length} of ${total}`); expect(announcement.textContent).toMatch(/more.*refine/i);
  fixture.key("ArrowDown");
  const selected = list.querySelector('[aria-selected="true"]')!;
  expect(fixture.input().getAttribute("aria-activedescendant")).toBe(selected.id);
  expect(document.activeElement).toBe(fixture.input());
  for (let i = 1; i < rows.length; i++) fixture.key("ArrowDown");
  expect(list.querySelector('[aria-selected="true"]')?.textContent).toContain(rows.at(-1)!.path);
  fixture.key("Escape"); expect(fixture.input().getAttribute("aria-expanded")).toBe("false");
  expect(fixture.input().hasAttribute("aria-activedescendant")).toBe(false);
});

it("5.2 rows distinguish duplicate names with path, group, and destination availability", async () => {
  const ready = favorite();
  const offline = favorite("remote", { kind: "not_connected", connection_id: "server", label: "Server" });
  offline.group = "Servers";
  fixture = destinationFixture({ search: async args => windowFor(args, [ready, offline]) });
  await fixture.open(); await fixture.edit("archive");
  const rows = [...fixture.host.querySelectorAll<HTMLElement>('[role="option"]')];
  expect(rows).toHaveLength(2);
  expect(rows[0]!.textContent).toContain(ready.name); expect(rows[0]!.textContent).toContain(ready.path);
  expect(rows[0]!.textContent).toContain(ready.group); expect(rows[0]!.textContent).toContain("Available");
  expect(rows[0]!.getAttribute("aria-disabled")).toBe("false");
  expect(rows[1]!.textContent).toContain(offline.path); expect(rows[1]!.textContent).toContain(offline.group);
  expect(rows[1]!.getAttribute("aria-disabled")).toBe("true");
  rows[0]!.click(); await settle();
  expect(fixture.input().value).toBe(ready.destination!.editable_text);
  expect(fixture.host.textContent).toContain("Directory: items keep their original names.");
  expect(fixture.sent).not.toHaveBeenCalled();
});

it("5.2 bounds the scroll viewport to eight fixed two-line rows using existing density tokens", async () => {
  const cssPath = "./styles/favorites.css";
  const style = document.createElement("style"); style.textContent = readFileSync(new URL(cssPath, import.meta.url), "utf8"); document.body.append(style);
  fixture = destinationFixture(); await fixture.open(); await fixture.edit("archive");
  const list = fixture.host.querySelector<HTMLElement>('[role="listbox"]')!;
  const row = list.querySelector<HTMLElement>('[role="option"]')!;
  // jsdom has no layout engine and resolves nested token calc() to none.
  // Check the matched stylesheet contract here; native acceptance measures it.
  const rules = [...style.sheet!.cssRules].filter((rule): rule is CSSStyleRule => rule.type === 1);
  expect(rules.map(rule => rule.selectorText)).toContain(".transfer-request__suggestions");
  const viewportRule = rules.find(rule => rule.selectorText === ".transfer-request__suggestions")!;
  const rowRule = rules.find(rule => rule.selectorText === ".transfer-request__suggestions .favorites-picker__row")!;
  expect(list.matches(viewportRule.selectorText)).toBe(true); expect(row.matches(rowRule.selectorText)).toBe(true);
  expect(viewportRule.style.getPropertyValue("max-height")).toBe("calc(var(--destination-row-height) * 8)");
  expect(getComputedStyle(list).overflowY).toBe("auto");
  expect(viewportRule.style.getPropertyValue("--destination-row-height").replaceAll(" ", "")).toBe("calc(var(--row-height)*2)");
  expect(rowRule.style.getPropertyValue("height")).toBe("var(--destination-row-height)");
});
