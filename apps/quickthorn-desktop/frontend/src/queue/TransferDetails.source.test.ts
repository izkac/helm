import { existsSync, readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const componentPath = new URL("./TransferDetails.tsx", import.meta.url);
const component = existsSync(componentPath) ? readFileSync(componentPath, "utf8") : "";
const store = readFileSync(new URL("./store.ts", import.meta.url), "utf8");
const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const band = readFileSync(new URL("./ActivityRow.tsx", import.meta.url), "utf8");
const drawer = readFileSync(new URL("./JobPanel.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

describe("TransferDetails — native shell dialog, not a second overlay system", () => {
  it("is a native dialog that opens with showModal and dismisses through closeShellDialog", () => {
    expect(component).toContain("<dialog");
    expect(component).toContain("class=\"shell-overlay");
    expect(component).toContain("dialogRef?.showModal()");
    expect(component).toContain("closeShellDialog(dialogRef)");
    expect(component).toContain("from \"../overlays/dialog\"");
  });

  it("does not send pause or cancel when Close or the dialog close path runs", () => {
    expect(component).toContain("props.onClose()");
    expect(component).not.toMatch(/onClose[\s\S]{0,200}(pauseJob|cancelJob|PauseJob|CancelJob)/);
    const closeHandler = component.slice(
      component.indexOf("function requestClose"),
      component.indexOf("function requestClose") + 280,
    );
    expect(closeHandler).toContain("closeShellDialog");
    expect(closeHandler).not.toMatch(/pause|cancel/i);
  });
});

describe("TransferDetails — two separately labelled tracks", () => {
  it("renders overall and current-file progressbars with distinct labels", () => {
    expect(component).toContain('role="progressbar"');
    expect(component).toMatch(/Overall progress|OVERALL/);
    expect(component).toMatch(/presented\(\)\.currentFile\.label/);
    const bars = component.match(/role="progressbar"/g) ?? [];
    expect(bars.length).toBeGreaterThanOrEqual(2);
  });
});

describe("TransferDetails — Copy path uses the NetworkPlaces clipboard pattern", () => {
  it("writes through navigator.clipboard.writeText (or the injected copyDisplayedPath helper that does)", () => {
    expect(component).toMatch(/copyDisplayedPath\(|navigator\.clipboard\.writeText\(/);
    expect(component).toMatch(/Copy path/);
  });
});

describe("TransferDetails — footer order", () => {
  it("keeps the helper on the left and Cancel / Pause / Close on the right", () => {
    expect(component).toContain("Closing this window keeps the copy running.");
    expect(component).toContain("Cancel operation");
    const footer = component.slice(component.indexOf("transfer-details__footer"));
    const cancelAt = footer.indexOf("Cancel operation");
    const pauseAt = footer.indexOf("Pause");
    const closeAt = footer.indexOf('"Close" : "Hide"');
    expect(cancelAt).toBeGreaterThan(-1);
    expect(pauseAt).toBeGreaterThan(cancelAt);
    expect(closeAt).toBeGreaterThan(pauseAt);
  });
});

describe("Details opens the dialog; Queue still opens the drawer", () => {
  it("both onOpenDetails callbacks call openDetails, not openPanel", () => {
    const jobPanelOpen = shell.slice(shell.indexOf("<JobPanel"), shell.indexOf("<ActivityRow"));
    const bandOpen = shell.slice(shell.indexOf("<ActivityRow"), shell.indexOf("<Show when={!fnBarHidden()"));
    expect(jobPanelOpen).toMatch(/onOpenDetails=\{\(jobId\)\s*=>/);
    expect(bandOpen).toMatch(/onOpenDetails=\{\(jobId\)\s*=>/);
    expect(jobPanelOpen).toMatch(/queue\.openDetails\(jobId\)/);
    expect(bandOpen).toMatch(/queue\.openDetails\(jobId\)/);
    expect(jobPanelOpen).not.toMatch(/queue\.openPanel\(jobId\)/);
    expect(bandOpen).not.toMatch(/queue\.openPanel\(jobId\)/);
  });

  it("Queue toggle still calls openPanel / closePanel", () => {
    const bandOpen = shell.slice(shell.indexOf("<ActivityRow"), shell.indexOf("<Show when={!fnBarHidden()"));
    expect(bandOpen).toMatch(/onTogglePanel=/);
    expect(bandOpen).toMatch(/queue\.openPanel\(\)/);
    expect(bandOpen).toMatch(/queue\.closePanel\(\)/);
  });

  it("main.tsx mounts TransferDetails from the store's detailsJobId", () => {
    expect(shell).toContain("TransferDetails");
    expect(shell).toMatch(/detailsJobId\(\)/);
    expect(store).toContain("detailsJobId");
    expect(store).toContain("openDetails");
    expect(store).toContain("closeDetails");
  });

  it("band and drawer still expose onOpenDetails rather than calling openPanel themselves", () => {
    expect(band).toContain("onOpenDetails");
    expect(drawer).toContain("onOpenDetails");
    expect(band).not.toMatch(/queue\.openPanel/);
    expect(drawer).not.toMatch(/queue\.openPanel/);
  });
});

describe("TransferDetails — width and token-only colour", () => {
  it("sizes the dialog in the compact design range via a named class, using tokens not literals", () => {
    expect(styles).toMatch(/\.transfer-details[\s\S]{0,400}width:\s*min\(/);
    const block = styles.slice(styles.indexOf(".transfer-details"), styles.indexOf(".transfer-details") + 500);
    expect(block).not.toMatch(/#[0-9a-fA-F]{3,8}/);
    expect(block).not.toMatch(/\brgb\(|\bhsl\(/);
  });
});
