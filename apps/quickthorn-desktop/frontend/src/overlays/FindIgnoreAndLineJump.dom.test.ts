// @vitest-environment jsdom
import { afterEach, expect, it } from "vitest";
import { render } from "solid-js/web";
import { byTestId, clickTestId, key, mountFind, settle, typeInto, unmountAll } from "./findOverlayHarness";
import { draftFromArgs } from "./findTestBackend";
import { FilePreview } from "./FilePreview.tsx";
import { createFilePreviewController } from "./filePreview";

afterEach(unmountAll);

it("submits Git ignore only when selected and restores saved criteria", async () => {
  const { backend } = mountFind({
    hits: [{ path: "/search/hit.txt" }],
    roots: ["/search", "/remote", "/project"],
    saved: [{ name: "Skip ignored", criteria: { ...draftFromArgs({ name: "*.txt" }), skip_git_ignored: true } }],
    coverage: {
      complete: true,
      skipped_git_ignored: 3,
      roots: [
        { state: "complete", git_ignore: "outside_worktree" },
        { state: "complete", git_ignore: "non_local" },
        { state: "complete", git_ignore: "applied" },
      ],
    },
  });
  await typeInto("find-name-input", "*.txt");
  await clickTestId("find-advanced-toggle");
  const checkbox = () => byTestId<HTMLInputElement>("find-skip-git-ignored");
  expect(checkbox().checked).toBe(false);
  await clickTestId("find-start");
  expect(backend.starts().at(-1)).not.toHaveProperty("skip_git_ignored");

  await clickTestId("find-advanced-toggle");
  await clickTestId("find-skip-git-ignored");
  expect(checkbox().checked).toBe(true);
  await clickTestId("find-start");
  expect(backend.starts().at(-1)).toMatchObject({ skip_git_ignored: true });

  await clickTestId("find-advanced-toggle");
  await clickTestId("find-skip-git-ignored");
  expect(checkbox().checked).toBe(false);
  await clickTestId("find-tab-saved");
  await clickTestId("find-saved-load");
  await clickTestId("find-advanced-toggle");
  expect(checkbox().checked).toBe(true);
  await clickTestId("find-start");
  expect(backend.starts().at(-1)).toMatchObject({ skip_git_ignored: true });
  expect(document.body.textContent).toMatch(/3 Git-ignored/i);
  expect(document.body.textContent).toMatch(/outside a Git worktree/i);
  expect(document.body.textContent).toMatch(/non-local/i);
});

it("displays the match position and opens the viewer and editor at that match", async () => {
  const { backend } = mountFind({ hits: [{ path: "/search/hit.txt" }], cursor: 0, session: 37 });
  Object.assign(backend.hits[0]!, { match_line: 2, match_column: 3, match_excerpt: { before: "a ", matched: "hit", after: " here" } });
  await typeInto("find-name-input", "*.txt");
  await clickTestId("find-start");
  await settle();
  expect(byTestId("find-hit-0").textContent).toContain("2:3");
  expect(byTestId("find-hit-0").querySelector(".find-overlay__excerpt mark")?.textContent).toBe("hit");
  expect(byTestId("find-hit-0").querySelector(".find-overlay__excerpt")?.textContent).toContain("a hit here");
  await clickTestId("find-view-hit");
  expect(backend.commands).toContainEqual({ Execute: { id: "view.open", args: { find_session: 37, find_hit: 0 } } });
  await key(byTestId("find-results"), "F4");
  expect(backend.commands).toContainEqual({ Execute: { id: "file.edit", args: { find_session: 37, find_hit: 0 } } });
});

it("opens a name-only archive hit by session and hit ID directly from Find", async () => {
  const { backend } = mountFind({
    hits: [{ path: "/search/example.zip/README.md" }],
    cursor: 0,
    session: 42,
  });
  await typeInto("find-name-input", "README.md");
  await clickTestId("find-start");
  await settle();
  await clickTestId("find-view-hit");
  expect(backend.commands).toContainEqual({
    Execute: { id: "view.open", args: { find_session: 42, find_hit: 0 } },
  });
});

it.each(["md", "csv"])("renders and scrolls to the matching source line in a %s viewer", async (extension) => {
  const lines = extension === "md"
    ? ["# Heading", "", "## Section", "", "**source needle**"]
    : ["name,value", 'first,"a', "", 'b"', "source needle,42"];
  const target = lines.length - 1;
  const path = `/search/hit.${extension}`;
  let lineTargeted = true;
  let richQueries = 0;
  const controller = createFilePreviewController({
    source: "view",
    query: async (query) => {
      if (typeof query === "string" || !("View" in query)) {
        richQueries++;
        throw new Error("rich preview unavailable in this fixture");
      }
      const { offset, len } = query.View;
      return { View: {
        path, mode: "text", encoding: "utf8", file_size: 100,
        navigation: lineTargeted ? { revision: 1, target_line: target } : null,
        search: null,
        payload: { Text: {
          lines: lines.slice(offset, offset + len).map((text, index) => ({
            line_index: offset + index, byte_offset: offset + index, text,
          })),
          exhausted: true, indexed_lines: lines.length, spans: [], match_spans: [],
        } },
      } };
    },
  });
  const host = document.createElement("div");
  document.body.append(host);
  const dispose = render(() => FilePreview({ controller, testIdPrefix: "viewer", richEnabled: true }), host);
  try {
    await controller.attach();
    await settle();
    const scroller = byTestId("viewer-scroller");
    expect(scroller.scrollTop).toBe(target * 20);
    expect(scroller.textContent).toContain(lines[target]);
    expect(richQueries).toBe(0);
    lineTargeted = false;
    await controller.attach();
    await settle();
    expect(controller.snapshot().modeExplicit).toBe(false);
    expect(richQueries).toBeGreaterThan(0);
  } finally {
    dispose();
    controller.dispose();
    host.remove();
  }
});
