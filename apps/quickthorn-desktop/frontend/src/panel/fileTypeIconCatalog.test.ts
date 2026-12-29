import { describe, expect, it } from "vitest";
import { lookup } from "./fileTypeIconCatalog";
import { phosphorPaths } from "../icons/phosphor";

describe("bundled file type artwork", () => {
  it("gives common document, source, media and archive types distinct file artwork", () => {
    const extensions = ["txt", "rs", "png", "mp3", "mp4", "zip", "pdf", "csv"];
    const paths = extensions.map(lookup);
    expect(paths.every((path) => path?.startsWith(phosphorPaths.file))).toBe(true);
    expect(new Set(paths).size).toBe(extensions.length);
    expect(lookup("json")).toBe(lookup("rs"));
    expect(lookup("jpg")).toBe(lookup("png"));
    expect(lookup("unknown-extension")).toBeNull();
    expect(lookup("__proto__")).toBeNull();
  });
});
