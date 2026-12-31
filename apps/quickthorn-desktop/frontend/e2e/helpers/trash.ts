import type { TauriPage } from "@srsholmes/tauri-playwright";

import { expect } from "../fixtures.ts";

/**
 * Press F8 and wait for the question. Right after a folder was opened the app
 * may refuse, say so, and ask to press again; then this does, once. A press
 * that is swallowed without a word still fails.
 */
export async function pressTrash(page: TauriPage, whatFailed: string): Promise<void> {
  const prompt = page.locator('[data-testid="confirm-delete-prompt"]');
  const refused = async () =>
    Boolean(await page.evaluate(`document.body.innerText.includes("Press the delete key again")`));

  await page.keyboard.press("F8");
  await expect
    .poll(async () => (await prompt.isVisible()) || (await refused()), {
      message: whatFailed,
      timeout: 15_000,
    })
    .toBe(true);
  if (await prompt.isVisible()) return;

  await new Promise((resolve) => setTimeout(resolve, 1_000));
  await page.keyboard.press("F8");
  await expect(prompt, whatFailed).toBeVisible({ timeout: 15_000 });
}
