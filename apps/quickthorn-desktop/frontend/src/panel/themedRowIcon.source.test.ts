import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const panel = readFileSync(new URL("./FilePanel.tsx", import.meta.url), "utf8");
const styles = readFileSync(new URL("../styles/base.css", import.meta.url), "utf8");
const catalog = readFileSync(new URL("./fileTypeIconCatalog.ts", import.meta.url), "utf8");

describe("themed row icon rendering", () => {
  it("renders the system's image when there is one and Quickthorn's artwork otherwise", () => {
    expect(panel).toContain("themedArt(iconPaths().get(fileTypeKey(entry().row)))");
    expect(panel).toMatch(/<img\s+class="row__icon"/);
    expect(panel).toContain('alt=""');
    expect(panel).toContain("<FileArtwork role={fileRole(fileTypeKey(props.row))} options={icons()} />");
  });

  it("admits themed folders while preserving the symlink glyph", () => {
    expect(panel).not.toContain("!props.row.is_dir && !props.row.is_symlink");
    expect(panel).toContain("<path d={phosphorPaths.symlink} />");
  });

  it("asks for the pixels a row icon really covers", () => {
    expect(panel).toContain("rowIconDevicePx(),");
  });

  it("sizes both icon arms from one rule, so a clamp cannot cover only the themed one", () => {
    // A wiring claim, which is all a stylesheet reading can honestly make:
    // the box is defined once on `.row__icon`, which both the bundled `<svg>`
    // and the themed `<img>` carry, and the `img` rule adds only aspect-ratio
    // behaviour. Whether the box actually clamps is measured in a browser by
    // `scripts/check-icon-clamp.mjs` — an earlier version of this test
    // asserted the *text* `max-height: 100%` and passed while that rule
    // computed to `none` and the icon was cropped instead of fitted.
    expect(styles).toMatch(
      /\n\.row__icon\s*\{[^}]*width: min\(var\(--row-icon\), var\(--row-height\)\);[^}]*height: min\(var\(--row-icon\), var\(--row-height\)\);/s,
    );
    expect(styles).toMatch(/img\.row__icon\s*\{[^}]*object-fit: contain;/s);
    expect(styles).not.toMatch(/img\.row__icon\s*\{[^}]*max-height: 100%;/s);
  });

  it("sends a themed image that fails to decode back to the bundled arm", () => {
    expect(panel).toContain("usableThemedSrc(props.src, failedSrc())");
    expect(panel).toContain("onError={() => setFailedSrc(src())}");
  });

  it("keeps the shell call out of the pane controller and inside the catalog", () => {
    expect(catalog).toMatch(/invoke<[^>]*>\("resolve_file_type_icons",/);
    expect(catalog).toMatch(/invoke<[^>]*>\("resolve_embedded_file_icons",/);
  });

  it("gates embedded icon context on local non-find-results directories in FilePanel", () => {
    expect(panel).toContain('(ch?.provider_kind === "Local" || ch?.provider_kind === "System") && ch.listing_kind !== "find_results"');
    expect(panel).toContain("win && localDirectory && icons().native_app_icons");
    expect(panel).toContain("themedArt(iconPaths().get(embeddedIconKey(entry().row)))");
  });
});
