import { describe, expect, it } from "vitest";
import { fileNameParts, pendingExtension } from "./fileNameParts";

describe("pane filename columns", () => {
  it.each([
    ["readme", false, "readme", ""],
    [".bashrc", false, ".bashrc", ""],
    [".config.json", false, ".config", "json"],
    ["archive.tar.gz", false, "archive.tar", "gz"],
    ["Photo.JPG", false, "Photo", "JPG"],
    ["trailing.", false, "trailing.", ""],
    ["résumé.文書", false, "résumé", "文書"],
    ["folder.backup", true, "folder.backup", ""],
  ])("keeps %s exact and splits only a file suffix", (name, is_dir, stem, extension) => {
    expect(fileNameParts({ name, is_dir })).toEqual({ stem, extension });
  });
});

describe("the extension column while a rename draft is open", () => {
  // Review round 2, finding 1: the cell must follow the draft, not the row, so
  // it can never state an extension the pending name no longer has. Derive
  // every expectation from the draft text, never from the row's original name.
  it.each([
    ["report.pdf", "report.pdf", false, "pdf"],
    ["report.pdf", "report.tar.gz", false, "gz"],
    ["report.pdf", "report", false, ""],
    ["report.pdf", ".bashrc", false, ""],
    ["report.pdf", "archive.", false, ""],
    ["folder.backup", "folder.new", true, ""],
  ])("draft %s -> %s yields extension %s", (_rowName, draft, isDir, expected) => {
    expect(pendingExtension(draft, isDir)).toBe(expected);
  });
});
