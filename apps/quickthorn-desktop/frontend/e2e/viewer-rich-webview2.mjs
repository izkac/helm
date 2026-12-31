/** Run the native Windows fixture against the exact freshly built Quickthorn binary. */
import { spawn } from "node:child_process";
import { copyFile, realpath, rm, writeFile } from "node:fs/promises";
import { createServer } from "node:net";
import { tmpdir } from "node:os";
import { basename, dirname, join, resolve } from "node:path";
import { setTimeout as wait } from "node:timers/promises";
import { chromium, expect } from "@playwright/test";
import { createSmokeFixture } from "./helpers/fixture.ts";

if (process.platform !== "win32" || !process.env.QUICKTHORN_DESKTOP_BIN) {
  throw new Error("Set QUICKTHORN_DESKTOP_BIN to the native Windows desktop executable");
}
const binary = await realpath(process.env.QUICKTHORN_DESKTOP_BIN);
const fixture = await createSmokeFixture();
const { root, isolation } = fixture;

function scrollingPdf(pageCount, pageBoxes = []) {
  const kids = Array.from({ length: pageCount }, (_, index) => `${3 + index * 2} 0 R`);
  const objects = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    `<< /Type /Pages /Count ${pageCount} /Kids [${kids.join(" ")}] >>`,
  ];
  for (let index = 0; index < pageCount; index++) {
    const color = index % 2 === 0 ? "1 0 0" : "0 0 1";
    const content = `${color} rg 0 0 100 80 re f\n`;
    const box = pageBoxes[index] ?? "100 80";
    objects.push(`<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${box}] /Contents ${4 + index * 2} 0 R >>`,
      `<< /Length ${content.length} >>\nstream\n${content}endstream`);
  }
  let pdf = "%PDF-1.4\n";
  const offsets = ["0000000000 65535 f \n"];
  for (const [index, object] of objects.entries()) {
    offsets.push(`${String(pdf.length).padStart(10, "0")} 00000 n \n`);
    pdf += `${index + 1} 0 obj\n${object}\nendobj\n`;
  }
  const xref = pdf.length;
  return pdf + `xref\n0 ${offsets.length}\n${offsets.join("")}trailer\n`
    + `<< /Size ${offsets.length} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
}

await writeFile(join(root, "rich.md"),
  "# Rendered fixture\n\n**NEEDLE 42**\n\nNEEDLE 81\n\n"
  + "<script>alert(1)</script>\n\n"
  + "![Image alt text](https://preview.invalid/image.png)\n"
  + Array.from({ length: 40 }, (_, i) => `\n## Section ${i + 1}\n\n${"Reading text. ".repeat(20)}\n`).join(""));
const header = Array.from({ length: 12 }, (_, i) => `Field${i + 1}`).join(",");
const record = ["row", ...Array.from({ length: 11 }, (_, i) => `cell${i + 2}-1234567890`)];
await writeFile(join(root, "rich.csv"), `${header}\n${(record.join(",") + "\n").repeat(19999)}final,${record.slice(1).join(",")}\n`);
await copyFile(
  new URL("../../../../crates/quickthorn-core/tests/fixtures/pdf/pages.pdf", import.meta.url),
  join(root, "rich.pdf"),
);
await writeFile(join(root, "scroll.pdf"), scrollingPdf(9));
// The narrow second page falls below one output pixel at the renderer's width cap.
await writeFile(join(root, "partial.pdf"), scrollingPdf(3, ["120 100", "4800 1", "120 100"]));
await writeFile(join(root, "retarget.txt"), "New quick view target\n");
await writeFile(join(root, "aliases.MARKDOWN"), "# Markdown alias\n");
await writeFile(join(root, "aliases.TSV"), "Field\tAmount\nFirst\t123\nSecond\t456\n");
await writeFile(join(root, "sample.json"), '{"count": 42}');
await writeFile(join(root, "book.epub"), Buffer.from([0x50, 0x4b, 0, 0]));
await writeFile(join(root, "binary"), Buffer.from([0, 1, 2, 255]));
await writeFile(join(root, "image.gif"), Buffer.from("R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==", "base64"));
const listener = createServer();
await new Promise((done, reject) => listener.once("error", reject).listen(0, "127.0.0.1", done));
const { port } = listener.address();
await new Promise((done) => listener.close(done));

const processUnderTest = spawn(binary, [root], {
  windowsHide: true,
  stdio: "ignore",
  env: {
    ...process.env,
    QUICKTHORN_SETTINGS_FILE: fixture.settingsFile,
    QUICKTHORN_SESSION_FILE: join(isolation, "session.toml"),
    QUICKTHORN_QUEUE_DIR: join(isolation, "queue"),
    QUICKTHORN_HOTLIST_FILE: join(isolation, "hotlist.toml"),
    QUICKTHORN_CONNECTIONS_FILE: join(isolation, "connections.toml"),
    QUICKTHORN_SAVED_SEARCHES_FILE: join(isolation, "saved-searches.json"),
    QUICKTHORN_FOLDER_SUGGESTIONS_FILE: join(isolation, "folder-suggestions.toml"),
    WEBVIEW2_USER_DATA_FOLDER: join(isolation, "webview"),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: `--remote-debugging-port=${port}`,
  },
});

let browser;
try {
  const endpoint = `http://127.0.0.1:${port}`;
  for (let attempt = 0; attempt < 60 && !browser; attempt++) {
    try {
      browser = await chromium.connectOverCDP(endpoint, { timeout: 1000 });
    } catch {
      if (processUnderTest.exitCode !== null) throw new Error("Quickthorn exited before WebView2 attached");
      await wait(500);
    }
  }
  if (!browser) throw new Error("WebView2 did not publish its debugging endpoint");
  const context = browser.contexts()[0];
  const page = context.pages()[0] ?? await context.waitForEvent("page");
  page.setDefaultTimeout(20_000);
  const network = [];
  page.on("request", (request) => network.push(request.url()));
  const select = (name) => page.getByTestId("pane-left-rows").locator(`.row[aria-label=${JSON.stringify(name)}]`).click();
  const viewerBody = page.getByTestId("viewer-scroller");
  const search = page.getByTestId("viewer-search-input");
  const pdfArea = (prefix) => page.getByTestId(prefix === "viewer" ? "viewer-overlay" : "quick-view");
  const pdfCanvas = (prefix, number) => pdfArea(prefix).locator(`[data-pdf-page="${number}"] canvas`);
  const center = (prefix, number) => pdfCanvas(prefix, number).evaluate((canvas) => {
    return [...canvas.getContext("2d").getImageData(canvas.width / 2, canvas.height / 2, 1, 1).data];
  });
  const red = [255, 0, 0, 255];
  const blue = [0, 0, 255, 255];
  async function expectPdfPage(prefix, number, total) {
    const area = pdfArea(prefix);
    const navigation = area.getByRole("group", { name: "PDF page navigation" });
    await expect(navigation.getByRole("spinbutton", { name: "Page" })).toHaveValue(String(number));
    await expect(navigation).toContainText(`/ ${total}`);
    await expect(pdfCanvas(prefix, number)).toBeInViewport();
    await expect.poll(() => center(prefix, number)).toEqual(number % 2 === 1 ? red : blue);
    const nearby = number === 1 || number === total ? 2 : 3;
    await expect(area.locator("[data-pdf-page]")).toHaveCount(nearby);
    await expect(area.locator("[data-pdf-page] canvas")).toHaveCount(nearby);
  }
  async function exercisePdfScroll(prefix) {
    const area = pdfArea(prefix);
    const body = page.getByTestId(`${prefix}-scroller`);
    const nav = area.getByRole("group", { name: "PDF page navigation" });
    await expectPdfPage(prefix, 1, 9);
    const height = await body.locator("[data-pdf-page]").first().evaluate((slot) => slot.offsetHeight);
    await body.hover();
    await page.mouse.wheel(0, height * 5);
    await expectPdfPage(prefix, 6, 9);
    await page.mouse.wheel(0, -height * 4);
    await expectPdfPage(prefix, 2, 9);
    await nav.getByRole("spinbutton", { name: "Page" }).fill("9");
    await nav.getByRole("spinbutton", { name: "Page" }).press("Enter");
    await expectPdfPage(prefix, 9, 9);
    await nav.getByRole("button", { name: "Previous page" }).click();
    await expectPdfPage(prefix, 8, 9);
  }
  async function open(name) {
    await select(name);
    await page.keyboard.press("F3");
    await expect(page.getByTestId("viewer-overlay")).toBeVisible();
  }
  async function close() {
    await page.getByTestId("viewer-close").click();
    await expect(page.getByTestId("viewer-overlay")).toBeHidden();
  }

  await open("rich.md");
  await expect(page.getByTestId("viewer-markdown").getByRole("heading", { name: "Rendered fixture" })).toBeVisible();
  await expect(page.getByTestId("viewer-markdown").locator("script,img")).toHaveCount(0);
  await page.getByTestId("viewer-mode-text").click();
  await expect(viewerBody).toContainText("# Rendered fixture");
  await viewerBody.press("Control+f");
  await page.getByTestId("viewer-search-regex").check();
  await search.fill("(");
  await search.press("Enter");
  await expect(page.locator('[data-error-kind="InvalidViewerRegex"]')).toBeVisible();
  await search.fill(String.raw`NEEDLE \d+`);
  await search.press("Enter");
  await expect(page.locator(".file-preview__match--active").filter({ hasText: "NEEDLE 42" })).toBeVisible();
  await search.press("Enter");
  await expect(page.locator(".file-preview__match--active").filter({ hasText: "NEEDLE 81" })).toBeVisible();
  await close();

  await open("rich.csv");
  await expect(page.getByTestId("viewer-table").getByText("Field1", { exact: true })).toBeVisible();
  await page.locator('[aria-label="Table navigation"] input').fill("20000");
  await page.getByRole("spinbutton", { name: "Row" }).press("Enter");
  await expect(page.getByTestId("viewer-table").getByRole("rowheader", { name: "20000", exact: true })).toBeVisible();
  await expect(page.getByTestId("viewer-table").getByText("final", { exact: true })).toBeVisible();
  await page.getByRole("button", { name: "Next columns" }).click();
  await expect(page.getByTestId("viewer-table").getByText("Field9", { exact: true })).toBeVisible();
  await close();

  await open("rich.pdf");
  await expectPdfPage("viewer", 1, 2);
  await viewerBody.press("Control+f");
  await expect(search).toBeVisible();
  await expect(page.getByTestId("viewer-search-regex")).not.toBeChecked();
  const pdfMarker = "%PDF-1.4";
  await search.fill(pdfMarker);
  await search.press("Enter");
  await expect(viewerBody.locator("mark.file-preview__match--active")
    .getByText(pdfMarker, { exact: true })).toBeVisible();
  await page.getByTestId("viewer-mode-auto").click();
  await expect(search).toBeHidden();
  await expectPdfPage("viewer", 1, 2);
  await page.getByRole("button", { name: "Next page" }).click();
  await expectPdfPage("viewer", 2, 2);
  await close();

  await open("scroll.pdf");
  await exercisePdfScroll("viewer");
  await close();
  await open("partial.pdf");
  await expect.poll(() => center("viewer", 1)).toEqual(red);
  const paperCorner = () => pdfCanvas("viewer", 1).evaluate((canvas) =>
    [...canvas.getContext("2d").getImageData(0, 0, 1, 1).data]);
  await expect.poll(paperCorner).toEqual([255, 255, 255, 255]);
  const partialNav = pdfArea("viewer").getByRole("group", { name: "PDF page navigation" });
  await partialNav.getByRole("button", { name: "Next page" }).click();
  await expect(pdfArea("viewer").locator('[data-pdf-page="2"]')).toContainText("render-limit");
  await partialNav.getByRole("button", { name: "Next page" }).click();
  await expect(pdfCanvas("viewer", 3)).toBeInViewport();
  await expect.poll(() => center("viewer", 3)).toEqual(red);
  await close();
  await open("rich.pdf");
  await expectPdfPage("viewer", 1, 2);
  await close();

  await select("rich.md");
  await page.keyboard.press("Control+q");
  await expect(page.getByTestId("quick-view-markdown").getByText("Rendered fixture")).toBeVisible();
  const heading = page.getByTestId("quick-view-markdown").getByRole("heading", { name: "Section 18", exact: true });
  await heading.evaluate(el => el.scrollIntoView({ block: "start" }));
  const relativeTop = () => heading.evaluate(el =>
    el.getBoundingClientRect().top - el.closest("[data-preview-body]").getBoundingClientRect().top);
  const originalTop = await relativeTop();
  await page.getByTestId("quick-view-expand").click();
  await expect.poll(async () => Math.abs(await relativeTop() - originalTop)).toBeLessThan(3);
  await page.keyboard.press("Escape");
  await expect.poll(async () => Math.abs(await relativeTop() - originalTop)).toBeLessThan(3);
  await select("rich.csv");
  const table = page.getByTestId("quick-view-table");
  await expect(table.getByRole("columnheader", { name: "Field1", exact: true })).toBeVisible();
  await table.getByRole("rowheader", { name: "35", exact: true }).evaluate(el => el.scrollIntoView({ block: "center" }));
  await page.getByTestId("quick-view-expand").click();
  await expect(table.getByRole("rowheader", { name: "35", exact: true })).toBeInViewport();
  await page.keyboard.press("Escape");
  await expect(table.getByRole("rowheader", { name: "35", exact: true })).toBeInViewport();
  await select("rich.md");
  await expect(page.getByTestId("quick-view-markdown")).toBeVisible();
  await page.getByRole("group", { name: "Quick view mode" }).getByRole("button", { name: "Text" }).click();
  await expect(page.getByTestId("quick-view-scroller")).toContainText("# Rendered fixture");
  await page.keyboard.press("Control+Shift+f");
  await expect(page.getByTestId("quick-view-search-regex")).toBeVisible();
  await select("scroll.pdf");
  await exercisePdfScroll("quick-view");
  const quick = page.getByTestId("quick-view");
  const expandedReader = page.getByRole("dialog", { name: "Expanded Quick View" });
  const body = page.getByTestId("quick-view-scroller");
  const sameBody = await body.elementHandle();
  await page.getByTestId("quick-view-expand").click();
  await expect(expandedReader).toBeVisible();
  expect(await expandedReader.evaluate(el => el.matches(":modal") && el.clientWidth >= innerWidth - 2)).toBe(true);
  await expectPdfPage("quick-view", 8, 9);
  await body.press("F8");
  await body.press("Escape");
  await expect(expandedReader).toBeHidden();
  // The page buttons were used in the preview, so the keyboard returns there.
  await expect(body).toBeFocused();
  expect(await body.evaluate((el, original) => el === original, sameBody)).toBe(true);
  await expectPdfPage("quick-view", 8, 9);
  await body.press("Escape");
  await expect(page.getByTestId("pane-left-rows")).toBeFocused();
  await page.keyboard.press("Control+Shift+q");
  await expect(expandedReader).toBeVisible();
  await page.getByTestId("quick-view-expand").click();
  await expect(expandedReader).toBeHidden();
  await expect(page.getByTestId("pane-left-rows")).toBeFocused();
  await select("rich.pdf");
  await expectPdfPage("quick-view", 1, 2);
  await select("retarget.txt");
  await expect(page.getByTestId("quick-view-scroller")).toContainText("New quick view target");
  await expect(page.getByTestId("quick-view").locator("canvas")).toHaveCount(0);
  await quick.getByRole("button", { name: "Close search" }).click();
  for (const [file, bodyId] of [
    ["aliases.MARKDOWN", "quick-view-markdown"], ["aliases.TSV", "quick-view-table"],
    ["sample.json", "quick-view-line-0"], ["book.epub", "quick-view-document-card"],
    ["binary", "quick-view-hex-0"], ["image.gif", "quick-view-image"],
  ]) {
    await select(file);
    await expect(page.getByTestId("quick-view-path")).toHaveText(file);
    await expect(page.getByTestId(bodyId)).toBeVisible();
    await expect(quick.getByRole("button", { name: "Preview", exact: true })).toHaveAttribute("aria-pressed", "true");
    await expect(page.getByTestId("quick-view-expand")).toBeVisible();
  }
  expect(network.some((url) => url.startsWith("https://preview.invalid"))).toBe(false);
  console.log("Windows WebView2 viewer product checks passed");
} finally {
  await browser?.close();
  if (processUnderTest.exitCode === null) processUnderTest.kill();
  const resolved = await realpath(isolation);
  if (dirname(resolved) === await realpath(resolve(tmpdir())) && basename(resolved).startsWith("quickthorn-pw-iso-")) {
    await rm(resolved, { recursive: true, force: true, maxRetries: 8, retryDelay: 150 });
  }
}
