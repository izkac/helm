import { readFileSync } from "node:fs";

import { describe, expect, it } from "vitest";

const component = readFileSync(new URL("./FileToolsOverlay.tsx", import.meta.url), "utf8");

describe("file tools dialog chrome", () => {
  it("is a labelled native dialog dismissed through the shared close path", () => {
    expect(component).toContain("<dialog");
    expect(component).toContain("dialogRef?.showModal()");
    expect(component).toContain("aria-label={TITLES[props.purpose]}");
    expect(component).toContain("onClose={onDialogClose}");
    expect(component).toContain("closeShellDialog(dialogRef)");
    // Esc, Close and the parent all converge on `close()`; unmounting alone
    // would skip the dialog's focus-restore path.
    expect(component).not.toContain("props.onClose()\n    dialogRef");
  });

  it("starts the core request on mount and releases it on close", () => {
    expect(component).toContain("controller.open(props.purpose)");
    expect(component).toContain("controller.close()");
    expect(component).toContain("controller.launch(application)");
    // Reactivity comes from the controller's own transitions; a view that
    // only re-reads after the operation settles can never show loading.
    expect(component).toContain("onChange: () => setTick((n) => n + 1)");
    expect(component).toContain("createFileToolController({");
    expect(component).toContain("source: props.source,");
  });

  it("renders honest metadata, per-file errors and the launch list from the controller", () => {
    expect(component).toContain("describeFileInformation(info)");
    expect(component).toContain('data-testid="file-tools-error"');
    expect(component).toContain('data-testid="file-tools-loading"');
    expect(component).toContain('data-testid="file-tools-row-errors"');
    expect(component).toContain('data-testid="open-with-unavailable"');
    expect(component).toContain('data-testid="open-with-application"');
    expect(component).toContain("{ Installed: { id: application.id } }");
    // No fabricated fallbacks: every displayed metadata value comes from
    // `describeFileInformation`, which marks nulls explicitly.
    expect(component).not.toMatch(/metadata\?\.\w+ \?\? 0/);
    expect(component).not.toContain("new Date(0)");
  });

  it("lets a user launch with a typed executable path, not only a discovered application", () => {
    // Labelled, keyboard-reachable control — same convention as the other
    // overlays' text inputs (id/for pair, shell-overlay__filter input).
    expect(component).toContain('id="open-with-executable-path"');
    expect(component).toContain('for="open-with-executable-path"');
    expect(component).toContain('data-testid="open-with-executable-path"');
    expect(component).toContain('data-testid="open-with-executable-launch"');
    // Empty/whitespace-only never reaches onLaunch — trimmed first, guarded
    // before the dispatch-shaped call is built.
    expect(component).toMatch(/const trimmed = executablePath\(\)\.trim\(\);\s*\n\s*if \(trimmed\.length === 0\) return;/);
    // Goes through the same `onLaunch` the installed-application list uses,
    // which forwards to `controller.launch` and the request id captured at
    // open time — never a second, ad hoc dispatch that could be redirected
    // by a later selection change.
    expect(component).toContain("onLaunch({ Executable: { path: trimmed } })");
    // The typed value is forwarded as a single opaque string field — never
    // split, quoted or otherwise treated as a shell command line.
    expect(component).not.toMatch(/trimmed\.split/);
  });
});
