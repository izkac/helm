import { afterEach, describe, expect, it, vi } from "vitest";

import {
  cursorStyleAttribute,
  densityAttribute,
  selectionOpacityPresentation,
  selectionStyleAttribute,
  themeAttribute,
  themeCycleAutorunSucceeded,
} from "./theme";

describe("mapping a persisted theme to the data-theme attribute", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("maps system to null so the media query in tokens.css keeps driving it", () => {
    expect(themeAttribute("system")).toBeNull();
  });

  it("passes explicit themes through unchanged", () => {
    expect(themeAttribute("dark")).toBe("dark");
    expect(themeAttribute("light")).toBe("light");
    expect(themeAttribute("night-quickthorn")).toBe("night-quickthorn");
  });

  it("falls back to system (null) for an unrecognized theme and warns", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

    const result = themeAttribute("solarized");

    expect(result).toBeNull();
    expect(warn).toHaveBeenCalledTimes(1);
    expect(warn.mock.calls[0]?.[0]).toContain("solarized");
  });

  it("does not warn for a recognized theme", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

    themeAttribute("dark");

    expect(warn).not.toHaveBeenCalled();
  });

  it("does not warn for system — it is a recognized value, not a fallback", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

    themeAttribute("system");

    expect(warn).not.toHaveBeenCalled();
  });
});

describe("mapping a persisted density to the data-density attribute", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("maps default to null so the base row grid in tokens.css keeps driving it", () => {
    expect(densityAttribute("default")).toBeNull();
  });

  it("passes explicit densities through unchanged", () => {
    expect(densityAttribute("compact")).toBe("compact");
    expect(densityAttribute("comfortable")).toBe("comfortable");
  });

  it("falls back to default (null) for an unrecognized density and warns", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

    const result = densityAttribute("cozy");

    expect(result).toBeNull();
    expect(warn).toHaveBeenCalledTimes(1);
    expect(warn.mock.calls[0]?.[0]).toContain("cozy");
  });

  it("does not warn for default — it is a recognized value, not a fallback", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

    densityAttribute("default");

    expect(warn).not.toHaveBeenCalled();
  });
});

describe("mapping a persisted cursor style to the data-cursor-style attribute", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("maps outline to null so the shipped 2px outline in base.css keeps driving it", () => {
    expect(cursorStyleAttribute("outline")).toBeNull();
  });

  it("passes explicit cursor styles through unchanged", () => {
    expect(cursorStyleAttribute("thin")).toBe("thin");
    expect(cursorStyleAttribute("bar")).toBe("bar");
    expect(cursorStyleAttribute("underline")).toBe("underline");
  });

  it("falls back to outline (null) for an unrecognized cursor style and warns", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

    const result = cursorStyleAttribute("glow");

    expect(result).toBeNull();
    expect(warn).toHaveBeenCalledTimes(1);
    expect(warn.mock.calls[0]?.[0]).toContain("glow");
  });
});

describe("mapping persisted selection style and opacity", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("maps fill to null and passes explicit selection styles through", () => {
    expect(selectionStyleAttribute("fill")).toBeNull();
    expect(selectionStyleAttribute("square")).toBe("square");
    expect(selectionStyleAttribute("bar")).toBe("bar");
    expect(selectionStyleAttribute("minimal")).toBe("minimal");
  });

  it("falls back to fill (null) for an unrecognized selection style and warns", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    expect(selectionStyleAttribute("neon")).toBeNull();
    expect(warn).toHaveBeenCalledTimes(1);
  });

  it("maps selection opacity to default/tinted/soft-text presentation states", () => {
    expect(selectionOpacityPresentation(100)).toEqual({
      cssValue: null,
      tinted: false,
      softText: false,
    });
    expect(selectionOpacityPresentation(75)).toEqual({
      cssValue: "75%",
      tinted: true,
      softText: false,
    });
    expect(selectionOpacityPresentation(40)).toEqual({
      cssValue: "40%",
      tinted: true,
      softText: true,
    });
    // Clamps below minimum into 15%.
    expect(selectionOpacityPresentation(5)).toEqual({
      cssValue: "15%",
      tinted: true,
      softText: true,
    });
  });
});

describe("judging whether QUICKTHORN_UI_AUTORUN=theme-cycle actually changed the theme", () => {
  const seen = (stored: string, attr: string | null) => ({ stored, attr });

  it("succeeds when the stored theme changed and the document shows it", () => {
    expect(themeCycleAutorunSucceeded(seen("dark", "dark"), seen("light", "light"), "light")).toBe(true);
    // System on a dark device and Dark render alike; the stored theme differs.
    expect(themeCycleAutorunSucceeded(seen("system", "dark"), seen("dark", "dark"), "dark")).toBe(true);
  });

  it("fails when nothing was stored — the guard a no-op dispatch must trip", () => {
    expect(themeCycleAutorunSucceeded(seen("dark", "dark"), seen("dark", "dark"), "dark")).toBe(false);
  });

  it("fails when the document still shows the old theme", () => {
    expect(themeCycleAutorunSucceeded(seen("dark", "dark"), seen("light", "dark"), "light")).toBe(false);
  });
});
