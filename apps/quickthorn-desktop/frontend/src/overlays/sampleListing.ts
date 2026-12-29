/**
 * Bounded synthetic listing for the Appearance sample — presentation data
 * only. Six pictured rows; never a stored path or a live workspace.
 */
export interface SampleEntry {
  name: string;
  kind: "dir" | "file";
  ext: string;
  size: string;
  modified: string;
  selected: boolean;
  cursor: boolean;
  hovered?: boolean;
}

const EM_DASH = "\u2014";

export const SAMPLE_ENTRIES: readonly SampleEntry[] = [
  {
    name: "Documents",
    kind: "dir",
    ext: "",
    size: EM_DASH,
    modified: "06 Sep 2026 08:21",
    selected: false,
    cursor: false,
  },
  {
    name: "Projects",
    kind: "dir",
    ext: "",
    size: EM_DASH,
    modified: "06 Sep 2026 10:07",
    selected: false,
    cursor: false,
  },
  {
    name: "README.md",
    kind: "file",
    ext: "md",
    size: "12 KB",
    modified: "06 Sep 2026 11:15",
    selected: false,
    cursor: true,
  },
  {
    name: "architecture.pdf",
    kind: "file",
    ext: "pdf",
    size: "142 KB",
    modified: "06 Sep 2026 13:22",
    selected: true,
    cursor: false,
  },
  {
    name: "benchmarks.csv",
    kind: "file",
    ext: "csv",
    size: "106 KB",
    modified: "06 Sep 2026 13:24",
    selected: false,
    cursor: false,
    hovered: true,
  },
  {
    name: "preview.png",
    kind: "file",
    ext: "png",
    size: "512 KB",
    modified: "06 Sep 2026 12:48",
    selected: false,
    cursor: false,
  },
];

export const SAMPLE_LABEL = "Sample listing";
