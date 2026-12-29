/** @vitest-environment jsdom */
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join } from "node:path";

import { describe, expect, it } from "vitest";

import { metadataFieldText } from "./overlays/fileTools";
import { folderCountsLabel } from "./overlays/FilePreview.tsx";
import { capacityPresentation } from "./panel/paneLocations";
import { transferSummary } from "./transferRequestText";

/**
 * UX-22: one byte-unit family everywhere. The pane's size column
 * (`panel/format.ts` `formatBytes`) is the most-seen surface, so it sets the
 * family — base 1024 with TC/Explorer labels (KB, MB, GB). Locations, the
 * viewer and Copy/Move used to say GiB/MiB or a raw "76 bytes".
 */
describe("byte units (UX-22)", () => {
  const GB = 1024 ** 3;

  it("Locations capacity, Copy/Move total, quick view and Properties use the pane's family", () => {
    expect(capacityPresentation(256 * GB, 12 * GB).copy).toBe("12 GB free of 256 GB");
    expect(transferSummary({ count: 2, total_bytes: 1536, origin: null } as never)).toContain("Total: 1.5 KB");
    expect(folderCountsLabel({ files: 1, folders: 0, total_bytes: 3 * 1024 * 1024, state: "complete" } as never))
      .toBe("1 file · 0 folders · 3.0 MB");
    expect(metadataFieldText(1536, "size")).toBe("1.5 KB (1,536 bytes)");
    expect(metadataFieldText(76, "size")).toBe("76 bytes");
  });

  it("no shipped frontend source spells IEC binary units", () => {
    const root = __dirname;
    const offenders: string[] = [];
    let scanned = 0;
    const walk = (dir: string) => {
      for (const name of readdirSync(dir)) {
        const path = join(dir, name);
        if (statSync(path).isDirectory()) {
          if (name !== "generated") walk(path);
          continue;
        }
        if (!/\.tsx?$/.test(name) || /\.test\.tsx?$/.test(name)) continue;
        // Comments may still name the units (e.g. "a file under 1 MiB").
        scanned += 1;
        const code = readFileSync(path, "utf8").replace(/\/\*[\s\S]*?\*\/|\/\/.*$/gm, "");
        if (/\b\d*\s?[KMGT]iB\b/.test(code)) offenders.push(path);
      }
    };
    walk(root);
    expect(scanned).toBeGreaterThan(100);
    expect(offenders).toEqual([]);
  });
});
