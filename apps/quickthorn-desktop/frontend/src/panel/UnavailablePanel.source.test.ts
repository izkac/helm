import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("./UnavailablePanel.tsx", import.meta.url), "utf8");
const main = readFileSync(new URL("../main.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");

describe("UnavailablePanel wiring", () => {
  it("keeps the FilePanel chrome testids the shell and e2e locate", () => {
    expect(source).toContain('data-testid={`pane-${props.side}-breadcrumbs`}');
    expect(source).toContain('data-testid={`pane-${props.side}-provider`}');
    expect(source).toContain("paneBreadcrumbTestId(props.side, index())");
    expect(source).toContain("paneFooterTestId(props.side)");
    expect(source).toContain('data-testid={`pane-${props.side}-capacity`}');
  });

  it("routes every action through the shared gateway, pane-addressed", () => {
    // Never a bare `execute(`/`dispatch(` import from coreCommandGateway:
    // the panel speaks only through its injected gateway instance.
    expect(source).not.toMatch(/import \{[^}]*\b(?:execute|dispatch)\b[^}]*\} from "\.\.\/coreCommandGateway"/);
    expect(source).toContain('NavigateRoute: { pane: props.side,');
    expect(source).toContain('"locations.open", { id: home, pane: props.side }');
    expect(source).toContain('"connections.connect", { nickname: plan.nickname }');
    expect(source).toContain("openSmbMountAssistance(");
  });

  it("renders no listing rows and no capacity number — only the honest labels", () => {
    expect(source).not.toContain("paneRowsTestId");
    expect(source).toContain("Capacity unavailable");
    expect(source).toContain("staleContextCopy(props.route.has_cached_context === true)");
    expect(source).toContain('data-capacity-state="unavailable"');
  });

  it("marks the cause and cached-context facts as data attributes for e2e", () => {
    expect(source).toContain("data-unavailable-cause={props.route.cause}");
    expect(source).toContain("data-cached-context=");
    expect(source).toContain("paneStopRetryTestId(props.side)");
    expect(source).toContain("paneRecoveryOutcomeTestId(props.side)");
  });

  it("steals no focus: no autofocus, no dialog, no focus() call", () => {
    expect(source).not.toContain("autofocus");
    expect(source).not.toContain("autoFocus");
    expect(source).not.toContain(".focus()");
    expect(source).not.toContain("<dialog");
  });

  it("reuses the pane's scrolling breadcrumb chrome, so a long retained remote path scrolls instead of clipping (task 5.4)", () => {
    expect(source).toContain('class="panel__breadcrumbs"');
    expect(styles).toMatch(/\.panel__breadcrumbs\s*\{[^}]*overflow-x:\s*auto/s);
  });
});

describe("main.tsx recovery dispatch wiring", () => {
  it("routes Unavailable tabs to UnavailablePanel ahead of CataloguePanel", () => {
    const unavailable = main.indexOf("unavailableRoute(tab().route)");
    const catalogue = main.indexOf("<CataloguePanel", unavailable);
    expect(unavailable).toBeGreaterThanOrEqual(0);
    expect(catalogue).toBeGreaterThan(unavailable);
    expect(main).toContain("<UnavailablePanel");
  });

  it("hands the N13 banner into FilePanel's banner slot for live retry rows", () => {
    expect(main).toContain("<RecoveryBanner");
    expect(main).toContain("banner={recoveryBannerFor(fileTab().tab)}");
    // The banner is for live rows only: a cause-set row is the N14 pane's.
    expect(main).toContain("if (row == null || row.cause != null || retry == null) return null;");
  });

  it("consumes Event::RecoveryChanged by re-querying both recovery surfaces", () => {
    expect(main).toContain("onRecoveryChanged(() => {");
    const handler = main.indexOf("onRecoveryChanged(() => {");
    expect(main.indexOf("refreshRecoverySnapshot()", handler)).toBeGreaterThan(handler);
    expect(main.indexOf("refreshRestoreSummary()", handler)).toBeGreaterThan(handler);
  });

  it("queries the bounded snapshots core exposes", () => {
    expect(main).toContain("RecoverySnapshot: { window: { offset: 0, len: 128 } }");
    expect(main).toContain('query("RestoreSnapshot")');
    expect(main).toContain("StopRecoveryAttempt: { path: row.path, attempt: attemptId }");
  });

  it("polls the restore report after startup instead of blocking on it", () => {
    expect(main).toContain("void pollRestoreSummary();");
    expect(main).toContain("latest.pending === 0");
  });
});
