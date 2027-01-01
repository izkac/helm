import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { segmentWindowLines } from "./filePreview";

const stylesDir = resolve(import.meta.dirname, "../styles");

describe("expanded syntax tokens and segment classes (task 4.1)", () => {
  it("defines --syntax-key, --syntax-type, and --syntax-operator in all 4 Standard and 3 Modern theme blocks", () => {
    const tokens = readFileSync(resolve(stylesDir, "tokens.css"), "utf8");
    for (const token of ["--syntax-key:", "--syntax-type:", "--syntax-operator:"]) {
      const count = tokens.split(token).length - 1;
      expect(count, `${token} should appear in all 4 Standard and 3 Modern theme blocks`).toBe(7);
    }
  });

  it("wires .file-preview__seg--key, --type, and --operator in base.css and filePreview.ts", () => {
    const base = readFileSync(resolve(stylesDir, "base.css"), "utf8");
    const ts = readFileSync(resolve(import.meta.dirname, "filePreview.ts"), "utf8");
    for (const cls of [
      "file-preview__seg--key",
      "file-preview__seg--type",
      "file-preview__seg--operator",
    ]) {
      expect(base).toContain(`.${cls}`);
      expect(ts).toContain(cls);
    }
  });

  it("maps key, type, and operator spans into PreviewSegments", () => {
    const rows = segmentWindowLines(
      [{ line_index: 0, byte_offset: 0, text: "[db]\nPORT=4000" }],
      [
        { start: 0, end: 4, kind: "type" },
        { start: 5, end: 9, kind: "key" },
        { start: 9, end: 10, kind: "operator" },
        { start: 10, end: 14, kind: "number" },
      ],
    );
    const kinds = rows[0]!.segments.map((s) => s.kind);
    expect(kinds).toContain("type");
    expect(kinds).toContain("key");
    expect(kinds).toContain("operator");
    expect(kinds).toContain("number");
  });
});
