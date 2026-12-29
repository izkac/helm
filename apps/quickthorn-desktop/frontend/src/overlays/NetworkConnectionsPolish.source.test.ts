/**
 * Structural source assertions for task 5.7 (workspace-network-connections):
 * semantic themes, narrow layouts, long names, enlarged text, reduced motion and
 * the accessibility contract for the one shared network editor
 * (`AddNetworkLocationOverlay`) and the saved manager (`ConnectionsOverlay`) —
 * plus the removal of the superseded controller entry points that task 5.6
 * proved had no remaining menu/palette/startup callers.
 *
 * Vitest runs in `environment: "node"`, so `.tsx`/`.ts` glue is asserted by
 * reading the file — the same idiom `KeymapSection.polish.source.test.ts` and
 * `AddNetworkLocationOverlayStyle.source.test.ts` already use.
 */
import { existsSync, readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { describe, expect, it } from "vitest";

const here = dirname(fileURLToPath(import.meta.url));
const read = (name: string) =>
  existsSync(resolve(here, name)) ? readFileSync(resolve(here, name), "utf8") : "";

const editor = read("./AddNetworkLocationOverlay.tsx");
const manager = read("./ConnectionsOverlay.tsx");
const connections = read("./connections.ts");
const mountChoice = read("./mountChoice.ts");
const mountDisconnect = read("./mountDisconnect.ts");
const focusTrap = read("./focusTrap.ts");
const main = readFileSync(resolve(here, "../main.tsx"), "utf8");
const css = readFileSync(resolve(here, "../styles/base.css"), "utf8");

/** The saved-manager section of base.css, up to the shared reduced-motion reset. */
const managerCss = (() => {
  const start = css.indexOf("/* ---- connection manager");
  const end = css.indexOf("/* ---- reduced motion", start);
  return start < 0 || end < 0 ? "" : css.slice(start, end);
})();

describe("task 5.7 drops the superseded setup-controller entry points", () => {
  it("removes the nickname-addressed legacy adapters from the controller", () => {
    expect(connections).not.toContain("editConnection");
    expect(connections).not.toContain("setDeleteConfirm");
    expect(connections).not.toContain("delete: deleteConnection");
    expect(connections).not.toContain("async function deleteConnection");
  });

  it("removes the discovered-prefill prop route the manager never used", () => {
    expect(connections).not.toContain("applyConnectionPrefill");
    expect(connections).not.toContain("ConnectionFormPrefill");
    expect(manager).not.toContain("applyConnectionPrefill");
    expect(manager).not.toContain("onPrefillConsumed");
    expect(manager).not.toContain("prefill?:");
  });

  it("removes the unused disconnect half of the mount-choice controller", () => {
    expect(mountChoice).not.toContain("async disconnect(");
  });

  it("removes the dead disconnect-plan helpers from the real module", () => {
    // The plan helpers lived in `mountDisconnect.ts`, not `mountChoice.ts`; the
    // earlier assertion named the wrong file and could never fail.
    expect(mountDisconnect).not.toContain("planMountDisconnect");
    expect(mountDisconnect).not.toContain("disconnectableMount");
    expect(mountDisconnect).not.toContain("DisconnectableMount");
  });

  it("routes the startup autorun through the id-addressed Forget path", () => {
    expect(main).not.toMatch(/controller\.delete\(/);
    expect(main).toContain("controller.requestForget(");
    expect(main).toContain("controller.confirmForget()");
  });
});

describe("the saved manager collapses to list-then-detail at narrow widths", () => {
  it("renders a Back control and hides the inactive pane", () => {
    expect(manager).toContain('data-testid="connections-back"');
    expect(manager).toContain('data-testid="connections-add-narrow"');
    expect(manager).toContain("connections-manager__list-pane--hidden");
    expect(manager).toContain("connections-manager__detail-pane--hidden");
    expect(manager).toContain("setDetailOpen(true)");
    expect(manager).toContain("setDetailOpen(false)");
  });

  it("tracks the narrow breakpoint from the same 720px media query the CSS uses", () => {
    expect(manager).toContain("(max-width: 720px)");
    expect(manager).toContain("matchMedia");
    expect(managerCss).toContain("@media (max-width: 720px)");
  });

  it("defines the Back and pane-visibility rules", () => {
    expect(managerCss).toMatch(/\.connections-manager__back\s*\{[^}]*display:\s*none/);
    expect(managerCss).toMatch(
      /\.connections-manager__list-pane--hidden,[\s\S]{0,80}\.connections-manager__detail-pane--hidden\s*\{[^}]*display:\s*none/,
    );
    expect(managerCss).toMatch(
      /@media \(max-width: 720px\)[\s\S]*\.connections-manager__back\s*\{[^}]*display:\s*(inline-flex|flex|block)/,
    );
  });
});

describe("long hosts, addresses and fingerprints stay readable and copyable", () => {
  it("keeps the accessible full name on a truncated row", () => {
    expect(manager).toContain("title={entry.nickname}");
    expect(manager).toContain("title={connectionRowSubtitle(entry)}");
  });

  it("wraps the detail summary and the editor's host-key details", () => {
    expect(manager).toContain("connections-detail-summary");
    expect(managerCss).toMatch(/\.connections-detail-summary\s*\{[^}]*overflow-wrap:\s*anywhere/);
    expect(css).toMatch(/\.add-network-location-overlay__host-key dd\s*\{[^}]*overflow-wrap:\s*anywhere/);
  });

  it("offers Copy on the saved address without leaking a secret", () => {
    expect(manager).toContain('data-testid="connections-copy-address"');
    expect(manager).toContain("navigator.clipboard.writeText");
    expect(manager).toContain('aria-live="polite"');
  });
});

describe("enlarged text and bounded dialogs", () => {
  it("bounds the setup dialog by the viewport instead of a fixed height", () => {
    expect(css).toMatch(
      /\.shell-overlay\.add-network-location-overlay\s*\{[^}]*width:\s*min\(44rem,\s*calc\(100vw - 2rem\)\)/,
    );
    expect(css).toMatch(
      /\.shell-overlay\.add-network-location-overlay\s*\{[^}]*max-height:\s*min\(/,
    );
    expect(css).not.toMatch(
      /\.shell-overlay\.add-network-location-overlay\s*\{[^}]*\n\s*height:\s*\d/,
    );
  });

  it("lets the manager panes shrink and their rows wrap rather than clip", () => {
    expect(managerCss).toMatch(/\.connections-manager__list-pane,[\s\S]{0,120}min-width:\s*0/);
    expect(managerCss).toMatch(/\.connections-row-actions\s*\{[^}]*flex-wrap:\s*wrap/);
  });
});

describe("accessibility contract for the one editor and the manager", () => {
  it("associates every field error with its field", () => {
    for (const pair of [
      [
        'aria-describedby="network-location-examples network-location-host-error"',
        'id="network-location-host-error"',
      ],
      [
        'aria-describedby="network-location-share-hint network-location-share-error"',
        'id="network-location-share-error"',
      ],
      [
        'aria-describedby="network-location-username-error"',
        'id="network-location-username-error"',
      ],
      [
        'aria-describedby="network-location-port-error"',
        'id="network-location-port-error"',
      ],
    ] as const) {
      expect(editor).toContain(pair[0]);
      expect(editor).toContain(pair[1]);
    }
  });

  it("announces the stage politely and leaves a quiet live region for outcomes", () => {
    const stageIndex = editor.indexOf('data-testid="network-location-stage"');
    const stageTag = editor.slice(
      editor.lastIndexOf("<p", stageIndex),
      editor.indexOf(">", stageIndex),
    );
    expect(stageTag).toContain('aria-live="polite"');
    expect(stageTag).toContain('role="status"');
    expect(editor).toContain("add-network-location-overlay__announcement");
    expect(editor).toMatch(
      /add-network-location-overlay__announcement"\s*\n?\s*aria-live="polite"/,
    );
  });

  it("traps Tab inside each modal step and restores focus to the invoker", () => {
    expect(focusTrap).toContain("export function trapTabFocus");
    expect(editor).toContain("trapTabFocus(dialogRef, event)");
    expect(manager).toContain("trapTabFocus(dialogRef, event)");
    // The trust step returns focus to the editor's primary action.
    expect(editor).toContain("trustButtonRef?.focus()");
    expect(editor).toContain("connectButtonRef?.focus()");
  });

  it("keeps the manager list semantic and single-focus", () => {
    expect(manager).toContain('role="listbox"');
    expect(manager).toContain('role="option"');
    expect(manager).toContain("aria-activedescendant");
    expect(manager).toContain("aria-selected");
  });
});

describe("semantic themes and reduced motion", () => {
  it("uses workspace tokens rather than literal colours in the manager chrome", () => {
    expect(managerCss).not.toMatch(/#[0-9a-f]{3,8}\b/i);
    expect(managerCss).not.toMatch(/\brgba?\(/);
    expect(managerCss).toContain("var(--border-subtle)");
    expect(managerCss).toContain("var(--text-secondary)");
  });

  it("freezes the dialog entrance under reduced motion", () => {
    expect(css).toMatch(
      /@media \(prefers-reduced-motion: reduce\)[\s\S]*\.shell-overlay\s*\{[^}]*animation:\s*none/,
    );
  });
});

describe("NW11 — the connection manager has room for two panes", () => {
  it("is wider than the shared dialog and gives the form the larger share", () => {
    expect(css).toMatch(/\.shell-overlay\.connections-overlay\s*\{[^}]*width:\s*min\(56rem,/);
    expect(css).toMatch(/\.connections-manager\s*\{[^}]*grid-template-columns:\s*minmax\(0, 2fr\) minmax\(0, 3fr\)/);
  });

  it("puts a saved row's actions on their own line, never beside its text", () => {
    expect(css).toMatch(/\.connections-overlay \.shell-overlay__row\s*\{[^}]*flex-direction:\s*column/);
  });
});
