import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.fn();
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...args: unknown[]) => invoke(...args) }));

/** A fresh module per test: the resident-delivery memo is
 *  module state, so it has to be re-created rather than reset by hand. */
async function freshCatalog() {
  vi.resetModules();
  return import("./fileTypeIconCatalog");
}

// Braces matter: `mockReset()` returns the mock, and an arrow that *returns*
// it hands vitest a value it treats as a per-test cleanup function — which it
// then calls, invoking `invoke()` with no arguments after every test.
beforeEach(() => {
  invoke.mockReset();
});

describe("themed file type catalog", () => {
  it("asks the shell for the exact requests at the configured size and returns what the theme answered", async () => {
    const catalog = await freshCatalog();
    invoke.mockResolvedValue([{ key: "rs", src: "data:image/svg+xml;base64,UlM=" }]);

    const art = await catalog.resolveThemed([
      { key: "rs", name: "main.rs" },
      { key: "png", name: "logo.png" },
    ]);

    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("resolve_file_type_icons", {
      requests: [
        { key: "rs", name: "main.rs" },
        { key: "png", name: "logo.png" },
      ],
      sizePx: catalog.THEMED_ICON_REQUEST_PX,
    });
    // `png` was asked for and not answered — an ordinary "no themed icon for
    // this type", which must reach the caller as an absence, not an entry.
    expect(art).toEqual(new Map([["rs", "data:image/svg+xml;base64,UlM="]]));
  });

  it("keeps each size's image apart, so a row never gets one drawn for another size", async () => {
    const catalog = await freshCatalog();
    invoke.mockImplementation(async (_command: string, { sizePx }: { sizePx: number }) => [{ key: "rs", src: `at ${sizePx}` }]);
    const request = [{ key: "rs", name: "main.rs" }];
    for (const px of [16, 24, 16]) {
      expect(await catalog.resolveThemed(request, px)).toEqual(new Map([["rs", `at ${px}`]]));
    }
    expect(invoke).toHaveBeenCalledTimes(2);
  });

  it("serves two panes asking at the same moment from one ask, not two", async () => {
    // The first-ask race: both panes mount together and commonly list
    // overlapping types. Recording only the *settled* answer let each pane
    // start its own round trip for the same key.
    const catalog = await freshCatalog();
    let answer: (value: { key: string; src: string }[]) => void = () => {};
    invoke.mockReturnValueOnce(new Promise((resolve) => { answer = resolve; }));

    const left = catalog.resolveThemed([{ key: "rs", name: "main.rs" }]);
    const right = catalog.resolveThemed([{ key: "rs", name: "lib.rs" }]);
    answer([{ key: "rs", src: "data:image/svg+xml;base64,UlM=" }]);

    // Discriminating: both panes get the artwork, from a single ask.
    expect(await left).toEqual(new Map([["rs", "data:image/svg+xml;base64,UlM="]]));
    expect(await right).toEqual(new Map([["rs", "data:image/svg+xml;base64,UlM="]]));
    expect(invoke).toHaveBeenCalledTimes(1);
  });

  it("lets a second pane join an ask that then fails, without an error of its own", async () => {
    const catalog = await freshCatalog();
    let fail: (reason: Error) => void = () => {};
    invoke.mockReturnValueOnce(new Promise((_resolve, reject) => { fail = reject; }));

    const left = catalog.resolveThemed([{ key: "rs", name: "main.rs" }]);
    const right = catalog.resolveThemed([{ key: "rs", name: "lib.rs" }]);
    fail(new Error("no icon theme"));

    // The pane that asked hears the failure and falls back; the pane that
    // merely joined simply has no themed art, which is the same outcome.
    await expect(left).rejects.toThrow("no icon theme");
    expect(await right).toEqual(new Map());
    expect(invoke).toHaveBeenCalledTimes(1);
  });

  it("bounds what it remembers, so a tree of novel extensions cannot grow it forever", async () => {
    const catalog = await freshCatalog();
    invoke.mockImplementation((...call: unknown[]) => {
      const { requests } = call[1] as { requests: { key: string }[] };
      return Promise.resolve(
        requests.map(({ key }) => ({ key, src: `data:image/svg+xml;base64,${key}` })),
      );
    });
    // Ask for more distinct types than the memo may hold, in batches, then
    // ask again for the very first one.
    const total = 600;
    for (let offset = 0; offset < total; offset += 16) {
      const batch = [];
      for (let i = offset; i < Math.min(offset + 16, total); i += 1) {
        batch.push({ key: `ext${i}`, name: `file.ext${i}` });
      }
      await catalog.resolveThemed(batch);
    }
    const asksBefore = invoke.mock.calls.length;

    await catalog.resolveThemed([{ key: "ext0", name: "file.ext0" }]);

    // The oldest entry was evicted, so it is asked for again — the bound is
    // real. Discriminating against an unbounded memo, which would answer
    // from memory and add no call.
    expect(invoke.mock.calls.length).toBe(asksBefore + 1);
    // …and a recently-seen type is still remembered, so eviction is
    // oldest-first rather than a wholesale clear.
    await catalog.resolveThemed([{ key: `ext${total - 1}`, name: `file.ext${total - 1}` }]);
    expect(invoke.mock.calls.length).toBe(asksBefore + 1);
  });

  it("reuses each resident type across panes", async () => {
    const catalog = await freshCatalog();
    invoke.mockResolvedValue([{ key: "rs", src: "data:image/png;base64,Rg==" }]);

    const first = await catalog.resolveThemed([{ key: "rs", name: "main.rs" }]);
    const second = await catalog.resolveThemed([{ key: "rs", name: "other.rs" }]);

    expect(invoke).toHaveBeenCalledTimes(1);
    expect(second).toEqual(first);
    expect(second).toEqual(new Map([["rs", "data:image/png;base64,Rg=="]]));
  });

  it("asks only for the types it has not already delivered", async () => {
    const catalog = await freshCatalog();
    invoke.mockResolvedValue([]);
    await catalog.resolveThemed([{ key: "rs", name: "main.rs" }]);
    invoke.mockClear();
    invoke.mockResolvedValue([{ key: "png", src: "data:image/png;base64,UA==" }]);

    const art = await catalog.resolveThemed([
      { key: "rs", name: "main.rs" },
      { key: "png", name: "logo.png" },
    ]);

    expect(invoke).toHaveBeenCalledWith("resolve_file_type_icons", {
      requests: [{ key: "png", name: "logo.png" }],
      sizePx: catalog.THEMED_ICON_REQUEST_PX,
    });
    expect(art).toEqual(new Map([["png", "data:image/png;base64,UA=="]]));
  });

  it("remembers an unavailable theme so it is asked once, and lets the caller fall back", async () => {
    const catalog = await freshCatalog();
    invoke.mockRejectedValue(new Error("themed icons are unavailable: no icon theme"));

    await expect(catalog.resolveThemed([{ key: "rs", name: "main.rs" }])).rejects.toThrow(
      "themed icons are unavailable",
    );
    invoke.mockClear();
    invoke.mockResolvedValue([{ key: "rs", src: "data:image/png;base64,Rg==" }]);
    await expect(catalog.resolveThemed([{ key: "rs", name: "main.rs" }])).resolves.toEqual(new Map());
    expect(invoke).not.toHaveBeenCalled();
  });

  it("still answers bundled artwork for every type the theme cannot supply", async () => {
    const catalog = await freshCatalog();
    expect(catalog.lookup("rs")).not.toBeNull();
    expect(catalog.lookup("unknown-extension")).toBeNull();
  });
});


describe("themed icon retained-byte regression", () => {
  it("evicts large payloads before the key count fills and reloads only evicted types", async () => {
    const catalog = await freshCatalog();
    const payloads = new Map([
      ["a", "A".repeat(600_000)], ["b", "B".repeat(350_000)], ["c", "C".repeat(150_000)],
    ]);
    invoke.mockImplementation((_command, { requests }) => Promise.resolve(
      requests.map(({ key }: { key: string }) => ({ key, src: payloads.get(key)! })),
    ));
    for (const key of payloads.keys()) await catalog.resolveThemed([{ key, name: `f.${key}` }]);
    const before = invoke.mock.calls.length;
    await catalog.resolveThemed([{ key: "b", name: "recent.b" }]);
    expect(invoke).toHaveBeenCalledTimes(before);
    const repeated = await catalog.resolveThemed([{ key: "a", name: "again.a" }]);
    expect(invoke).toHaveBeenCalledTimes(before + 1);
    expect(repeated.get("a")).toBe(payloads.get("a"));
  });

  it("does not retain or publish one oversized image, and later small icons still resolve", async () => {
    const catalog = await freshCatalog();
    invoke.mockResolvedValueOnce([{ key: "huge", src: "X".repeat(2 * 1024 * 1024) }]);
    expect(await catalog.resolveThemed([{ key: "huge", name: "f.huge" }])).toEqual(new Map());
    invoke.mockResolvedValueOnce([{ key: "small", src: "small image" }]);
    expect(await catalog.resolveThemed([{ key: "small", name: "f.small" }])).toEqual(new Map([["small", "small image"]]));
  });
});

it("keeps pending requests coalesced under capacity pressure without remembering busy as absent", async () => {
  const catalog = await freshCatalog();
  const releases: Array<() => void> = [];
  invoke.mockImplementation((_command, { requests }) => new Promise(resolve => {
    releases.push(() => resolve(requests.map(({ key }: { key: string }) => ({ key, src: `image:${key}` }))));
  }));
  const batch = (prefix: string) => Array.from({ length: 16 }, (_, i) => ({ key: `${prefix}${i}`, name: `f.${prefix}${i}` }));
  const first = catalog.resolveThemed(batch("a"));
  const second = catalog.resolveThemed(batch("b"));
  const waiting = catalog.resolveThemed(batch("c"));
  const joined = catalog.resolveThemed([{ key: "a15", name: "other.a15" }]);
  expect(invoke).toHaveBeenCalledTimes(2);
  releases[0]!();
  expect((await first).get("a15")).toBe("image:a15");
  expect((await joined).get("a15")).toBe("image:a15");
  for (let i = 0; i < 10; i++) await Promise.resolve();
  expect(invoke).toHaveBeenCalledTimes(3);
  releases[1]!(); releases[2]!();
  await second;
  expect((await waiting).get("c15")).toBe("image:c15");
});

it("bounds mixed-size batch results as well as the shared resident store", async () => {
  const catalog = await freshCatalog();
  const requests = Array.from({ length: 16 }, (_, i) => ({ key: `type${i}`, name: `f.type${i}` }));
  const payloads = requests.map(({ key }, i) => ({ key, src: String(i).repeat(i % 2 ? 500 : 200_000) }));
  invoke.mockResolvedValue(payloads);
  const art = await catalog.resolveThemed(requests);
  const bytes = [...art].reduce((sum, [key, src]) => sum + 64 + 2 * (key.length + src.length), 0);
  expect(bytes).toBeLessThanOrEqual(2 * 1024 * 1024);
  expect(art.get("type15")).toBe(payloads[15]!.src);
  expect(art.get("type14")).toBe(payloads[14]!.src);
});


it("forwards a folder's loaded kind and exact name to the desktop bridge", async () => {
  const catalog = await freshCatalog();
  invoke.mockResolvedValue([{ key: "/directory", src: "folder image" }]);
  const request = { key: "/directory", name: "Folder With Spaces.rs", is_dir: true };
  expect(await catalog.resolveThemed([request])).toEqual(new Map([[request.key, "folder image"]]));
  expect(invoke).toHaveBeenCalledWith("resolve_file_type_icons", {
    requests: [request], sizePx: catalog.THEMED_ICON_REQUEST_PX,
  });
});

describe("expanded bundled fallback artwork and embedded icon catalog", () => {
  it("provides distinct bundled fallback artwork for unregistered executable, binary, config, and shortcut extensions", async () => {
    const catalog = await freshCatalog();
    const exe = catalog.lookup("exe");
    const bin = catalog.lookup("bin");
    const pak = catalog.lookup("pak");
    const dat = catalog.lookup("dat");
    const ini = catalog.lookup("ini");
    const lnk = catalog.lookup("lnk");
    const json = catalog.lookup("json");

    expect(exe).not.toBeNull();
    expect(bin).not.toBeNull();
    expect(pak).toBe(bin);
    expect(dat).toBe(bin);
    expect(ini).not.toBeNull();
    expect(lnk).not.toBeNull();
    expect(json).not.toBeNull();
    expect(new Set([exe, bin, ini, lnk, json]).size).toBe(5);
  });

  it("invokes resolve_embedded_file_icons with tab, generation, and bounded coalesced caching", async () => {
    const catalog = await freshCatalog();
    invoke.mockResolvedValue([
      { key: "scopeA\u0000AppLauncher.exe\u00001024\u0000100", src: "data:image/png;base64,QUJD" },
    ]);

    const req = {
      key: "/embedded/AppLauncher.exe\u00001024\u0000100",
      cacheKey: "scopeA\u0000AppLauncher.exe\u00001024\u0000100",
      name: "AppLauncher.exe",
      size: 1024,
      mtime: 100,
    };
    const first = await catalog.resolveEmbedded(7, 42, [req]);
    expect(first).toEqual(new Map([[req.key, "data:image/png;base64,QUJD"]]));
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(invoke).toHaveBeenCalledWith("resolve_embedded_file_icons", {
      tab: 7,
      generation: 42,
      requests: [{
        key: req.cacheKey,
        name: "AppLauncher.exe",
        size: 1024,
        mtime: 100,
      }],
      sizePx: catalog.THEMED_ICON_REQUEST_PX,
    });

    // Second request for same cacheKey hits resident embedded cache without another IPC call.
    const second = await catalog.resolveEmbedded(7, 42, [req]);
    expect(second).toEqual(first);
    expect(invoke).toHaveBeenCalledTimes(1);

    // Same filename in a different directory scope uses a distinct cacheKey and asks again.
    const otherScope = { ...req, cacheKey: "scopeB\u0000AppLauncher.exe\u00001024\u0000100" };
    invoke.mockResolvedValueOnce([
      { key: otherScope.cacheKey, src: "data:image/png;base64,WFlZ" },
    ]);
    const third = await catalog.resolveEmbedded(8, 1, [otherScope]);
    expect(third).toEqual(new Map([[otherScope.key, "data:image/png;base64,WFlZ"]]));
    expect(invoke).toHaveBeenCalledTimes(2);
  });
});
