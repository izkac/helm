// git-quick-view-diff group 3 review: the shell wiring the overlays rely on.
import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const shell = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

it("treats File History as a modal that suppresses pane chords", () => {
  expect(shell).toMatch(/const overlayChordState = \(\) => \(\{[\s\S]*?settingsOpen:[^\n]*gitHistoryOpen\(\)/);
});

it("greys out the Git file commands in the palette while Git is off", () => {
  expect(shell).toMatch(/command\.id === "git\.file_history" \|\| command\.id === "git\.quick_view_diff"\) && !gitSettings\(\)\?\.enabled/);
});

it("re-reads Quick View's Git diff when a Git scan lands or the setting flips", () => {
  expect(shell).toMatch(/const quickViewGitRevision = \(\) =>\s*`\$\{gitSettings\(\)\?\.enabled === true\}:\$\{Object\.values\(gitRevisions\)/);
  expect(shell.match(/quickViewGitRevision=\{quickViewGitRevision\(\)\}/g)).toHaveLength(2);
  expect(shell).toContain("gitRevision={props.quickViewGitRevision}");
});
