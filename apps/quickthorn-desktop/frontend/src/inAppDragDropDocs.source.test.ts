import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const readRepoDoc = (name: string) =>
  readFileSync(new URL(`../../../../docs/${name}`, import.meta.url), "utf8").replace(
    /\s+/g,
    " ",
  );

describe("in-app drag-and-drop documentation", () => {
  it("documents the shipped user contract", () => {
    const userGuide = readRepoDoc("user-guide.md");
    const runningGuide = readRepoDoc("running-quickthorn.md");

    for (const guide of [userGuide, runningGuide]) {
      expect(guide).toContain("opposite pane's current directory");
      expect(guide).toContain(
        "Normal and Ctrl-modified drops copy; Shift-modified drops move",
      );
      expect(guide).toContain("Ctrl wins when both are held");
      expect(guide).toContain("existing selection wins over the dragged row");
      expect(guide).toContain("When the selection is empty, the dragged row is used");
      expect(guide).toContain(
        "F5/F6 open an editable transfer request dialog and start only after confirmation",
      );
      expect(guide).toContain(
        "Drag and drop submit directly without opening that dialog",
      );
      expect(guide).toContain(
        "A drop on a real child directory row targets that child; background or an ordinary file row targets the pane's current directory",
      );
      expect(guide).toMatch(/same-pane drops do no work/i);
      // The feature ships: native export out of Quickthorn, cancellation safety, and
      // external drops queueing a copy. A stale claim of "not supported" here
      // would contradict the proven native-gesture behaviour.
      expect(guide).toContain("OS-accessible files can be dragged into another application");
      expect(guide).toContain("cancellation never deletes the source");
      expect(guide).toContain("External file drops queue a copy into the hovered pane");
      expect(guide).toContain(
        "Remote and archive sources retain internal drag behavior without an implicit download",
      );
      expect(guide).not.toMatch(/OS drag-out and drag-in are not supported/);
    }

    // The user guide additionally spells out the copy-locally-first refusal
    // and is honest about which platforms actually ran the native gesture.
    expect(userGuide).toContain("refuses the drag with a hint to copy it locally first");
    expect(userGuide).toContain("Windows and macOS have no runtime verification yet");
  });

  it("keeps drag and drop accepted when the final V2-b scope closes", () => {
    const plan = readRepoDoc("V2-PLAN.md");

    expect(plan).toContain("**In-app drag and drop: implemented and accepted.**");
    expect(plan).toContain("**V2-b: complete.**");
    expect(plan).not.toContain("**Still open:** in-app drag & drop");
  });
});
