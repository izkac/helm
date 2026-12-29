/** Full filenames remain authoritative when visible name and suffix are split. */
export async function rowNames(
  page: { evaluate<T>(script: string): Promise<T> },
  selector: string,
): Promise<string[]> {
  return JSON.parse(await page.evaluate<string>(`JSON.stringify(Array.from(
    document.querySelectorAll(${JSON.stringify(selector)}),
    (row) => row.getAttribute("aria-label") ?? ""
  ))`));
}
