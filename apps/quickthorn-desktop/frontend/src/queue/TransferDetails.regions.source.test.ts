import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const component = readFileSync(new URL("./TransferDetails.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

const statsBlock = component.slice(
  component.indexOf("transfer-details__stats"),
  component.indexOf("</section>", component.indexOf("transfer-details__stats")),
);
const currentFileSection = component.slice(
  component.indexOf('aria-label={presented().currentFile.label}'),
  component.indexOf("transfer-details__tabs-block"),
);
const tabsBlock = component.slice(
  component.indexOf("transfer-details__tabs-block"),
  component.indexOf("transfer-details__files"),
);

describe("overall region", () => {
  it("uses file outcomes and keeps the remaining time beside overall progress", () => {
    expect(statsBlock).toContain("presented().outcomeCounts");
    expect(statsBlock).toContain("presented().speed");
    expect(statsBlock).toContain("presented().elapsed");
    expect(component).not.toContain("presented().totalWork");
    expect(component).toContain("transfer-details__eta");
  });
});

describe("current file region — its own percentage, never the overall one", () => {
  it("shows the file percentage beside the filename only once", () => {
    const nameLine = currentFileSection.slice(
      currentFileSection.indexOf("transfer-details__current-line"),
      currentFileSection.indexOf("transfer-details__track"),
    );
    expect(nameLine).toContain("transfer-details__current-name");
    expect(nameLine).toContain("transfer-details__percent");
    expect(nameLine).toContain("currentFilePercentText()");
    expect(currentFileSection.match(/currentFilePercentText\(\)/g)).toHaveLength(1);
  });

  it("derives that percentage from the current-file track alone", () => {
    const at = component.indexOf("const currentFilePercentText");
    expect(at).toBeGreaterThan(-1);
    const accessor = component.slice(at, at + 260);
    expect(accessor).toContain("presented().currentFile");
    expect(accessor).not.toContain("overall");
  });

  it("never reads the overall track inside the current-file region", () => {
    expect(currentFileSection).not.toContain("overall.percent");
    expect(currentFileSection).not.toContain("presented().overall");
  });

  it("keeps the finalizing phase note instead of a frozen filename", () => {
    expect(currentFileSection).toContain("currentFile.phaseNote");
  });
});

describe("Files / Issues tabs — count chips", () => {
  it("renders each tab's count as a chip while the accessible name keeps the full label", () => {
    expect(tabsBlock).toContain("transfer-details__tab-count");
    expect(tabsBlock).toContain("aria-label={filesTabLabel(filesTotal())}");
    expect(tabsBlock).toContain("aria-label={issuesTabLabel(issuesTotal())}");
    const chips = tabsBlock.match(/transfer-details__tab-count/g) ?? [];
    expect(chips.length, "both tabs need a count chip").toBe(2);
  });

  it("styles the chip as a pill that reads as selected on the active tab", () => {
    const chip = styles.slice(styles.indexOf(".transfer-details__tab-count {"));
    expect(chip).toMatch(/border-radius:\s*999px;/);
    expect(styles).toContain(".transfer-details__tab--active .transfer-details__tab-count");
  });
});
