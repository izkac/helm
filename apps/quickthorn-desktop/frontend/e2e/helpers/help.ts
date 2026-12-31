import type { Page } from "@playwright/test";

export interface RegistryRow {
  id: string;
  title: string;
  bindings: string[];
  category: string;
}

function splitBindings(text: string): string[] {
  const value = text.trim();
  return value.toLocaleLowerCase() === "unbound"
    ? []
    : value.split(",").map((binding) => binding.trim()).filter(Boolean);
}

/** Read every registered command from core. */
export async function readCoreRegistry(page: Page): Promise<RegistryRow[]> {
  return await page.evaluate(`window.__TAURI_INTERNALS__
    .invoke("run_query", { query: { Commands: { query: null } } })
    .then((result) => result.Commands.map(({ id, title, category, bindings }) => ({ id, title, category, bindings })))`) as RegistryRow[];
}

/** Read the complete, non-virtualized palette list after its fresh registry query lands. */
export async function readPaletteRegistry(page: Page): Promise<RegistryRow[]> {
  const rows = await page.evaluate(`Array.from(document.querySelectorAll(
    'dialog[aria-label="Command palette"] .shell-overlay__row'
  )).map((row) => ({
    id: row.getAttribute('data-command-id') ?? '',
    title: row.querySelector('.shell-overlay__row-title')?.textContent?.trim() ?? '',
    category: row.getAttribute('data-command-category') ?? '',
    visibleCategory: row.querySelector('.shell-overlay__row-category')?.textContent?.trim() ?? '',
    bindings: row.querySelector('.shell-overlay__row-meta')?.textContent?.trim() ?? '',
  }))`) as Array<{
    id: string;
    title: string;
    category: string;
    visibleCategory: string;
    bindings: string;
  }>;
  return rows.map((row) => {
    if (row.category !== row.visibleCategory) {
      throw new Error(
        `palette category metadata differs from visible text for ${row.id}: ` +
          `${JSON.stringify(row.category)} versus ${JSON.stringify(row.visibleCategory)}`,
      );
    }
    return {
      id: row.id,
      title: row.title,
      category: row.category,
      bindings: splitBindings(row.bindings),
    };
  });
}

/**
 * Read Help's complete visible projection.
 *
 * The redesigned row shows the action name and its keys; the stable id and
 * the registered category moved behind the per-row Details disclosure, so
 * registry parity is read from the row's own `data-command-*` metadata
 * (exactly as `readPaletteRegistry` already does) rather than by expanding
 * every disclosure. An unassigned command renders `No shortcut` as ordinary
 * text, not a keycap, so its binding list is naturally empty.
 */
export async function readHelpRegistry(page: Page): Promise<RegistryRow[]> {
  return await page.evaluate(`Array.from(document.querySelectorAll(
    '.help-overlay__command[data-testid^="help-command-"]'
  )).map((row) => ({
    id: row.querySelector('.help-overlay__row')?.getAttribute('data-command-id') ?? '',
    title: row.querySelector('.help-overlay__command-title')?.textContent?.trim() ?? '',
    category: row.querySelector('.help-overlay__row')?.getAttribute('data-command-category') ?? '',
    bindings: Array.from(row.querySelectorAll('.help-overlay__binding-cap'))
      .map((cap) => cap.textContent?.trim() ?? ''),
  }))`) as RegistryRow[];
}

/** The visible presentation group each search result names as context. */
export async function readHelpRowContexts(page: Page): Promise<string[]> {
  return JSON.parse(
    (await page.evaluate(`JSON.stringify(Array.from(
      document.querySelectorAll('.help-overlay__command-context')
    ).map((el) => el.textContent.trim()))`)) as string,
  ) as string[];
}

export function canonicalRegistry(rows: readonly RegistryRow[]) {
  return [...rows]
    .map((row) => ({
      id: row.id,
      title: row.title,
      category: row.category,
      bindings: [...row.bindings].sort(),
    }))
    .sort((left, right) => left.id.localeCompare(right.id));
}

/** Replace Help search through its visible text field and wait for projection. */
export async function replaceSearch(page: Page, value: string): Promise<void> {
  await page.getByTestId("help-search").fill(value);
}
