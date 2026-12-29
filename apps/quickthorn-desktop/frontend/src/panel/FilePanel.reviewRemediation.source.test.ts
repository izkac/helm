import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const source = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");

describe("FilePanel reviewed exact-window and virtual-list wiring", () => {
  it("replaces the bootstrap total with current WindowResult total everywhere geometry is decided", () => {
    expect(source).toContain("const listingTotal = () => initialReading() ? 0 : viewLength(window_(), props.total);");
    expect(source).toContain("needsRefetch(viewport, listingTotal(), held())");
    expect(source).toContain("windowFor(viewport, listingTotal())");
    expect(source).toContain(
      "scrollTopToRevealCursor(cursorIndex, viewport, listingTotal())",
    );
    expect(source).toContain("height: `${spacerHeight()}px`");
    expect(source).toContain("? listingTotal() * rowHeight()");
    expect(source).toContain(": Math.ceil(listingTotal() / gridColumns()) * geometry.heightPx;");
  });

  it("applies reveal-only cursor projection immediately and keeps refetch bounded", () => {
    expect(source).not.toContain("decision.direction");
    expect(source).toContain(`const cursorIndex = decision.revealCursorIndex;
    if (cursorIndex == null) return;`);
    expect(source).toContain(`    const viewport = currentViewport();
    const next = scrollTopToRevealCursor(cursorIndex, viewport, listingTotal());
    if (sameListing && glideTargetPx != null) {
      glideTo(next);
    } else if (next !== viewport.scrollTopPx) {
      scroller.scrollTop = next;
      void fetchWindow();
    }`);
  });

  it("never scrolls a keyboard glide past drawn rows or back to a promised landing", () => {
    // Held PgUp/PgDn scrolled ahead of the rendered window and flashed the
    // pane blank; a landed cursor the preview already promised scrolled it back.
    expect(source).toContain(
      "const next = scrollTopWithinRows(glideTargetPx, viewport, held(), rows().length);",
    );
    expect(source).toContain("createEffect(on(window_, continueGlide, { defer: true }));");
    expect(source).toContain(
      "if (sameListing && previewAccountsFor(untrack(preview), cursorIndex)) return;",
    );
    // Every refetch while paging stays directional, the forced one included.
    expect(source).toContain("async function fetchWindow(force = false, pagingDirection = activePagingDirection()) {");
  });

  it("ties filtered empty copy to the committed chrome filter", () => {
    expect(source).toContain("panelEmptyCopy(chrome()?.filter ?? null)");
    expect(source).toContain("{emptyCopy().title}");
    expect(source).toContain("{emptyCopy().hint}");
  });

  it("wires the container-focused listbox to only mounted virtual cursor options", () => {
    expect(source).toContain('aria-multiselectable="true"');
    expect(source).toContain("aria-activedescendant={renderedCursorOptionId()}");
    expect(source).toContain("const option = () => virtualOptionMetadata(props.side, entry(), listingTotal());");
    expect(source).toContain("id={option().id}");
    expect(source).toContain("aria-posinset={option().posInSet}");
    expect(source).toContain("aria-setsize={option().setSize}");
  });
});
