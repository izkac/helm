/**
 * Source audit for the mount chooser modal (task 5.3, N19).
 *
 * NETWORKING's enumerated correction for the modal screens: one centered,
 * viewport-bounded layer with a dim backdrop and focus protection. Generated
 * vertical offsets and missing dimming are not an alternate modality.
 */
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const overlay = readFileSync(new URL("./MountChoiceOverlay.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");

describe("mount chooser modality", () => {
  it("is one centered, viewport-bounded native modal with a dim backdrop", () => {
    expect(overlay).toContain("showModal()");
    expect(overlay).toContain('data-testid="mount-choice-overlay"');
    const rules = styles.match(/\.mount-choice[^{]*\{[^}]*\}/gs)?.join("\n") ?? "";
    expect(rules).toContain("max-height:");
    expect(rules).toContain("max-width:");
    expect(styles).toMatch(/\.mount-choice::backdrop\s*\{[^}]*background:\s*var\(--scrim\)/s);
    expect(rules).not.toMatch(/#[0-9a-f]{3,8}\b|rgba?\(|hsla?\(/i);
  });

  it("traps focus while open and restores it to the invoking row", () => {
    expect(overlay).toContain("closeShellDialog");
    expect(overlay).toContain("props.onClose");
    expect(overlay).toContain("props.returnFocus");
    expect(overlay).toContain('event.key === "Tab"');
    expect(overlay).toContain('event.key === "Escape"');
  });
});

describe("mount chooser content", () => {
  it("lists each instance with its meaningful label, details and disconnect capability", () => {
    expect(overlay).toContain("mountChoiceOptions(");
    expect(overlay).toContain('type="radio"');
    expect(overlay).toContain("option.label");
    expect(overlay).toContain("option.detail");
    expect(overlay).toContain("option.disconnectReason");
    expect(overlay).toContain("This share is mounted more than once.");
  });

  it("matches the reference's dialog composition", () => {
    // Close ✕ and a drive glyph in the header; the disconnect capability is a
    // per-option note, not a dialog-level action on the selection.
    expect(overlay).toContain('data-testid="mount-choice-close"');
    expect(overlay).toContain("phosphorPaths.close");
    expect(overlay).toContain("phosphorPaths.provLocal");
    expect(overlay).toContain("mount-choice__option-note");
    expect(overlay).not.toContain('data-testid="mount-choice-disconnect"');
    expect(overlay).not.toContain("choice.disconnect(");
    // Two footer actions, in reference order.
    const actions = overlay.slice(overlay.indexOf('class="mount-choice__actions"'));
    expect(actions.indexOf("Cancel")).toBeLessThan(actions.indexOf("Open in"));
  });

  it("opens only the selected mount, through the shared gateway", () => {
    expect(overlay).toContain("createMountChoice(");
    expect(overlay).toContain("choice.open(");
    expect(overlay).toContain("selected()");
    // The first candidate may pre-select the radio, but never be acted on.
    expect(overlay).not.toMatch(/choice\.(open|disconnect)\(props\.candidates\[0\]/);
    expect(overlay).toContain("const chosen = () => props.candidates.find(");
  });
});

describe("shell wiring", () => {
  it("mounts one chooser, fed by the pane and by core's ambiguous refusal", () => {
    expect(main).toContain('import { MountChoiceOverlay } from "./overlays/MountChoiceOverlay"');
    expect(main.match(/<MountChoiceOverlay/g)).toHaveLength(1);
    expect(main).toContain("setMountChoice(");
    expect(main).toContain("ambiguousMountCandidates(");
  });
});
