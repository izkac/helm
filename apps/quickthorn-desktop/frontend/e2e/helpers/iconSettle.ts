/**
 * Wait until every row icon has loaded and the icon signature is stable across
 * two polls — themed icons arrive asynchronously, and a capture taken while
 * they stream in is not deterministic. Plain polling loop (no test-framework
 * dependency); throws on timeout.
 */
export async function waitForIconsSettled(
  page: { evaluate: (script: string) => Promise<unknown> },
  timeoutMs = 30_000,
): Promise<void> {
  const signatureScript = `JSON.stringify([...document.querySelectorAll(".row__icon")].map((e) =>
    e.tagName + ":" + (e.getAttribute("src") ?? "").length + ":" + (e.complete ? 1 : 0)
  ))`;
  const deadline = Date.now() + timeoutMs;
  let previous: string | undefined;
  for (;;) {
    const current = String(await page.evaluate(signatureScript));
    if (current.length <= 2) {
      throw new Error("no row icons in the DOM at all");
    }
    if (previous === current) return;
    previous = current;
    if (Date.now() > deadline) {
      throw new Error(`row icons did not settle within ${timeoutMs}ms`);
    }
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
}
