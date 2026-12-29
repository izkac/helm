import { describe, expect, it, vi } from "vitest";
import type { EmbeddedIconRequest, FileTypeArt, FileTypeRequest } from "./fileTypeIcons";
import {
  createFileTypeIcons,
  embeddedIconKey,
  fileTypeKey,
  isEmbeddedIconCandidate,
  themedArt,
  usableThemedSrc,
  EMBEDDED_ICON_BATCH_SIZE,
  ICON_BATCH_SIZE,
  ICON_WINDOW_LIMIT,
} from "./fileTypeIcons";

const file = (name: string) => ({ name, is_dir: false, is_symlink: false });

/** The types this window enriches, derived exactly the way production does —
 *  never a count copied out of a brief. */
const windowKeys = (rows: readonly { name: string; is_dir: boolean; is_symlink: boolean }[]) => [
  ...new Set(rows.slice(0, ICON_WINDOW_LIMIT).map(fileTypeKey).filter(Boolean)),
];

/** A catalog with images for every type except `unanswered`, which stands for
 *  a type the system icon theme has no icon for. */
function harness(options: {
  themed?: (requests: readonly FileTypeRequest[]) => Promise<ReadonlyMap<string, string>>;
} = {}) {
  const jobs = new Map<number, () => void>();
  let sequence = 0;
  const resolveThemed = vi.fn(options.themed ?? ((requests: readonly FileTypeRequest[]) =>
    Promise.resolve<ReadonlyMap<string, string>>(
      new Map(
        requests
          .filter((request) => request.key !== "unanswered")
          .map((request) => [request.key, `data:image/png;base64,${request.name}`]),
      ),
    )));
  const publish = vi.fn();
  const icons = createFileTypeIcons({
    publish,
    load: () => Promise.resolve({ resolveThemed }),
    schedule: (job) => { const id = ++sequence; jobs.set(id, job); return () => { jobs.delete(id); }; },
  });
  const settle = async () => { for (let i = 0; i < 4; i++) await Promise.resolve(); };
  const tick = async () => {
    const next = jobs.entries().next().value;
    if (next) { jobs.delete(next[0]); next[1](); }
    await settle();
  };
  const drain = async () => { for (let guard = 0; jobs.size > 0 && guard < 2000; guard++) await tick(); };
  const requestedKeys = () => resolveThemed.mock.calls.flatMap(([requests]) => requests.map((r) => r.key));
  const requestedNames = () => resolveThemed.mock.calls.flatMap(([requests]) => requests.map((r) => r.name));
  const published = () => publish.mock.lastCall![0] as ReadonlyMap<string, FileTypeArt>;
  return { icons, jobs, resolveThemed, publish, tick, drain, settle, requestedKeys, requestedNames, published };
}

describe("file type artwork arms", () => {
  it("has no image until the system supplies one, which sends the row to Quickthorn's artwork", () => {
    expect(themedArt({ src: "data:image/png;base64,QQ==" })).toBe("data:image/png;base64,QQ==");
    expect(themedArt(undefined)).toBeUndefined();
  });

  it("drops a themed image that failed to decode, so the row falls back instead of showing nothing", () => {
    const broken = "data:image/png;base64,bm90LWEtcG5n";
    // Before it fails, it is the icon to draw.
    expect(usableThemedSrc(broken, null)).toBe(broken);
    // After it fails, there is no themed arm — which is what sends the row
    // down `EntryIcon`'s fallback chain to bundled artwork. The alternative
    // is the one state where a row has an empty icon cell.
    expect(usableThemedSrc(broken, broken)).toBeUndefined();
  });

  it("does not punish the next row to reuse a recycled cell for the previous row's broken image", () => {
    // Pane rows are recycled on scroll, so a boolean "this cell failed" flag
    // would blank a perfectly good icon for whatever row landed there next.
    const broken = "data:image/png;base64,bm90LWEtcG5n";
    const fine = "data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=";
    expect(usableThemedSrc(fine, broken)).toBe(fine);
    // …and a row with no themed art at all is unaffected either way.
    expect(usableThemedSrc(undefined, broken)).toBeUndefined();
    expect(usableThemedSrc(undefined, null)).toBeUndefined();
  });
});

describe("themed file type icons", () => {
  it("supplies the theme's image, one request per distinct type, named by its first row", async () => {
    const h = harness();
    const rows = [file("a.rs"), file("b.RS"), file("c.png"), file("README"), { ...file("dir.rs"), is_dir: true }];
    h.icons.setWindow("one", rows);
    await h.drain();
    expect(h.requestedKeys()).toEqual(windowKeys(rows));
    // Duplicate `b.RS` is skipped; the directory retains its loaded kind.
    expect(h.requestedNames()).toEqual(["a.rs", "c.png", "README", "dir.rs"]);
    expect(h.published()).toEqual(new Map<string, FileTypeArt>([
      ["rs", { src: "data:image/png;base64,a.rs" }],
      ["png", { src: "data:image/png;base64,c.png" }],
      ["/name/README", { src: "data:image/png;base64,README" }],
      ["/directory", { src: "data:image/png;base64,dir.rs" }],
    ]));
  });

  it("keeps resident themed artwork through listing generation refreshes without a fallback publication", async () => {
    const h = harness();
    h.icons.setWindow("tab:directory:1", [file("a.dat"), file("removed.png")]);
    await h.drain();
    const resident = h.published().get("dat");
    expect(themedArt(resident)).toBe("data:image/png;base64,a.dat");
    h.publish.mockClear();

    // A watcher refresh changes generation and names, but the surviving type
    // already has an image. Dropping it remounts every visible image cell.
    h.icons.setWindow("tab:directory:2", [file("b.dat"), file("new.rs")]);
    expect(h.published()).toEqual(new Map([["dat", resident]]));
    await h.drain();
    for (const [published] of h.publish.mock.calls) {
      expect(published.get("dat")).toEqual(resident);
      expect(published.has("png")).toBe(false);
    }
    expect(h.requestedKeys()).toEqual(["dat", "png", "rs"]);
  });

  it("leaves a type the theme has no icon for out of the map, with nothing reported as an error", async () => {
    const h = harness();
    h.icons.setWindow("one", [file("a.unanswered"), file("b.rs")]);
    await h.drain();
    expect(h.requestedKeys()).toEqual(["unanswered", "rs"]);
    expect(h.published()).toEqual(new Map([["rs", { src: "data:image/png;base64,b.rs" }]]));
  });

  it("asks again at the new size, and never shows an image drawn for the old one", async () => {
    const answers: ((art: ReadonlyMap<string, string>) => void)[] = [];
    const h = harness({ themed: () => new Promise((yes) => { answers.push(yes); }) });
    const rows = [file("a.rs")];
    h.icons.setWindow("one", rows, undefined, true, 16);
    await h.drain();
    // The display scale changes while the first answer is still on its way.
    h.icons.setWindow("one", rows, undefined, true, 24);
    answers[0]!(new Map([["rs", "at 16"]]));
    await h.settle();
    await h.drain();
    expect(h.published().size).toBe(0);
    answers[1]!(new Map([["rs", "at 24"]]));
    await h.settle();
    expect(h.resolveThemed.mock.calls.map((call) => (call as unknown[])[1])).toEqual([16, 24]);
    expect(themedArt(h.published().get("rs"))).toBe("at 24");
    // The same size again reuses the answer.
    h.icons.setWindow("two", rows, undefined, true, 24);
    await h.drain();
    expect(h.resolveThemed).toHaveBeenCalledTimes(2);
    expect(themedArt(h.published().get("rs"))).toBe("at 24");
  });

  it("asks the theme once per distinct type however many rows share it", async () => {
    const h = harness();
    const rows = Array.from({ length: 5000 }, (_, i) => file(i % 2 === 0 ? `f${i}.rs` : `f${i}.png`));
    h.icons.setWindow("one", rows);
    await h.drain();
    expect(h.requestedKeys()).toEqual(windowKeys(rows));
    expect(h.requestedKeys()).toHaveLength(2);
  });

  it("keeps one job and at most one batch of requests in flight while scrolling a wide-variety window", async () => {
    const h = harness();
    const rows = Array.from({ length: ICON_WINDOW_LIMIT * 3 }, (_, i) => file(`file.type${i}`));
    h.icons.setWindow("one", rows);
    while (h.jobs.size) {
      expect(h.jobs.size).toBe(1);
      const before = h.requestedKeys().length;
      await h.tick();
      expect(h.requestedKeys().length - before).toBeLessThanOrEqual(ICON_BATCH_SIZE);
    }
    expect(h.requestedKeys()).toEqual(windowKeys(rows));
    expect(h.requestedKeys()).toHaveLength(ICON_WINDOW_LIMIT);
  });

  it("discards a themed delivery that lands after navigation", async () => {
    let release!: (art: ReadonlyMap<string, string>) => void;
    const held = new Promise<ReadonlyMap<string, string>>((yes) => { release = yes; });
    const h = harness({ themed: () => held });
    h.icons.setWindow("old", [file("a.rs")]);
    await h.tick();
    await h.tick();
    expect(h.requestedKeys()).toEqual(["rs"]);
    h.icons.setWindow("new", [file("b.png")]);
    release(new Map([["rs", "data:image/png;base64,stale"]]));
    await h.settle();
    expect([...h.published().values()]).not.toContainEqual({ src: "data:image/png;base64,stale" });
    expect(h.published().has("rs")).toBe(false);
  });

  it("publishes nothing more once disposed mid-delivery", async () => {
    let release!: (art: ReadonlyMap<string, string>) => void;
    const held = new Promise<ReadonlyMap<string, string>>((yes) => { release = yes; });
    const h = harness({ themed: () => held });
    h.icons.setWindow("one", [file("a.rs")]);
    await h.tick();
    await h.tick();
    const publications = h.publish.mock.calls.length;
    h.icons.dispose();
    release(new Map([["rs", "data:image/png;base64,late"]]));
    await h.settle();
    expect(h.publish).toHaveBeenCalledTimes(publications);
    expect(h.jobs.size).toBe(0);
  });

  it("treats an unavailable theme as ordinary: rows keep Quickthorn's artwork and the type is never re-asked", async () => {
    const h = harness({ themed: () => Promise.reject(new Error("themed icons are unavailable: no icon theme")) });
    h.icons.setWindow("one", [file("a.rs")]);
    await h.drain();
    expect(h.resolveThemed).toHaveBeenCalledTimes(1);
    expect(h.published()).toEqual(new Map());
    h.icons.setWindow("two", [file("a.rs"), file("b.rs")]);
    await h.drain();
    expect(h.resolveThemed).toHaveBeenCalledTimes(1);
    expect(h.published()).toEqual(new Map());
  });

  it("does not ask the theme at all when the catalog has no themed channel", async () => {
    const jobs = new Map<number, () => void>();
    let sequence = 0;
    const publish = vi.fn();
    const icons = createFileTypeIcons({
      publish,
      load: () => Promise.resolve({}),
      schedule: (job) => { const id = ++sequence; jobs.set(id, job); return () => { jobs.delete(id); }; },
    });
    icons.setWindow("one", [file("a.rs")]);
    for (let guard = 0; jobs.size > 0 && guard < 100; guard++) {
      const next = jobs.entries().next().value!;
      jobs.delete(next[0]);
      next[1]();
      for (let i = 0; i < 4; i++) await Promise.resolve();
    }
    expect(publish).toHaveBeenLastCalledWith(new Map());
  });
});


describe("pane icon retained-byte regression", () => {
  it("bounds published artwork and cached images by bytes while keeping mixed-size enrichment live", async () => {
    const payloads = new Map(Array.from({ length: 24 }, (_, i) => [
      `type${i}`, String.fromCharCode(65 + i).repeat(i % 2 === 0 ? 300_000 + i : 1000 + i),
    ]));
    const h = harness({ themed: async (requests) => new Map(requests.map(({ key }) => [key, payloads.get(key)!])) });
    const rows = [...payloads.keys()].map(key => file(`f.${key}`));
    h.icons.setWindow("mixed", rows);
    await h.drain();
    for (const [published] of h.publish.mock.calls) {
      const bytes = [...(published as ReadonlyMap<string, FileTypeArt>)].reduce((sum, [key, value]) =>
        sum + 64 + 2 * (key.length + value.src.length), 0);
      expect(bytes).toBeLessThanOrEqual(2 * 1024 * 1024);
    }
    expect(themedArt(h.published().get("type23"))).toBe(payloads.get("type23"));
    expect(themedArt(h.published().get("type22"))).toBe(payloads.get("type22"));
    const before = h.requestedKeys().length;
    h.icons.setWindow("revisit", [rows[0]!]);
    await h.drain();
    expect(h.requestedKeys().length).toBe(before + 1);
    expect(themedArt(h.published().get("type0"))).toBe(payloads.get("type0"));
  });
});


describe("directory and extensionless icon wiring", () => {
  it("coalesces ordinary folders, preserves suffixless names, and leaves symlinks out", async () => {
    const h = harness();
    const folders = Array.from({ length: 100 }, (_, i) => ({ ...file(`folder${i}.rs`), is_dir: true }));
    h.icons.setWindow("kinds", [...folders, file("README"), file("Makefile"), file(".profile"),
      { ...file("linked-directory"), is_dir: true, is_symlink: true }]);
    await h.drain();
    expect(h.requestedNames()).toEqual(["folder0.rs", "README", "Makefile", ".profile"]);
    expect(h.resolveThemed.mock.calls[0]![0][0]).toMatchObject({ is_dir: true });
    expect(new Set(h.requestedKeys()).size).toBe(h.requestedNames().length);
    for (const row of [folders[0]!, file("README"), file("Makefile")]) {
      expect(themedArt(h.published().get(fileTypeKey(row)))).toBe(`data:image/png;base64,${row.name}`);
    }
    expect(fileTypeKey({ ...file("link.rs"), is_symlink: true })).toBe("");
  });

  it("reserves distinct namespaces for directory, extension and suffixless names", () => {
    const keys = [
      fileTypeKey({ ...file("directory"), is_dir: true }),
      fileTypeKey(file("file.directory")), fileTypeKey(file("README")),
      fileTypeKey(file("file.README")), fileTypeKey(file("Makefile")),
      fileTypeKey(file(".profile")),
    ];
    expect(new Set(keys).size).toBe(keys.length);
    expect(keys.every(Boolean)).toBe(true);
  });
});

describe("embedded per-file icon scheduling", () => {
  it("identifies allowlisted self-iconized rows and excludes symlinks and ordinary files", () => {
    expect(isEmbeddedIconCandidate({ name: "AppLauncher.exe", is_dir: false, is_symlink: false })).toBe(true);
    expect(isEmbeddedIconCandidate({ name: "App.lnk", is_dir: false, is_symlink: false })).toBe(true);
    expect(isEmbeddedIconCandidate({ name: "Safari.app", is_dir: true, is_symlink: false })).toBe(true);
    expect(isEmbeddedIconCandidate({ name: "Firefox.desktop", is_dir: false, is_symlink: false })).toBe(true);
    expect(isEmbeddedIconCandidate({ name: "link.exe", is_dir: false, is_symlink: true })).toBe(false);
    expect(isEmbeddedIconCandidate({ name: "ffmpeg.dll", is_dir: false, is_symlink: false })).toBe(false);
    expect(isEmbeddedIconCandidate({ name: "data.json", is_dir: false, is_symlink: false })).toBe(false);
    expect(isEmbeddedIconCandidate({ name: "folder", is_dir: true, is_symlink: false })).toBe(false);
  });

  it("upgrades visible local executables in bounded batches while keeping per-type artwork intact and dropping stale deliveries", async () => {
    const jobs = new Map<number, () => void>();
    let seq = 0;
    let resolvePending!: (value: ReadonlyMap<string, string>) => void;
    const resolveEmbedded = vi.fn((_tab: number, _gen: number, requests: readonly EmbeddedIconRequest[]) => {
      if (requests.some((r) => r.name === "slow.exe")) {
        return new Promise<ReadonlyMap<string, string>>((resolve) => { resolvePending = resolve; });
      }
      return Promise.resolve<ReadonlyMap<string, string>>(
        new Map(requests.map((r) => [r.key, `data:image/png;base64,EMB:${r.name}`])),
      );
    });
    const publish = vi.fn();
    const icons = createFileTypeIcons({
      publish,
      load: () => Promise.resolve({
        resolveThemed: (reqs) => Promise.resolve(new Map(reqs.map((r) => [r.key, `data:image/png;base64,TYPE:${r.key}`]))),
        resolveEmbedded,
      }),
      schedule: (job) => { const id = ++seq; jobs.set(id, job); return () => { jobs.delete(id); }; },
    });
    const settle = async () => { for (let i = 0; i < 6; i++) await Promise.resolve(); };
    const drain = async () => {
      for (let guard = 0; jobs.size > 0 && guard < 200; guard++) {
        const next = jobs.entries().next().value;
        if (next) { jobs.delete(next[0]); next[1](); }
        await settle();
      }
    };

    const rows = [
      ...Array.from({ length: 10 }, (_, i) => ({ name: `app${i}.exe`, is_dir: false, is_symlink: false, size: 100 + i, mtime: 50 })),
      { name: "lib.dll", is_dir: false, is_symlink: false, size: 500, mtime: 50 },
    ];
    icons.setWindow("1:local:/apps:1", rows, { tab: 1, generation: 1, scopeKey: "local:/apps" });
    await drain();

    expect(resolveEmbedded).toHaveBeenCalledTimes(2);
    expect(resolveEmbedded.mock.calls[0]![2].length).toBeLessThanOrEqual(EMBEDDED_ICON_BATCH_SIZE);
    const art = publish.mock.lastCall![0] as ReadonlyMap<string, FileTypeArt>;
    expect(themedArt(art.get(embeddedIconKey(rows[0]!)))).toBe("data:image/png;base64,EMB:app0.exe");
    expect(themedArt(art.get(fileTypeKey(rows[0]!)))).toBe("data:image/png;base64,TYPE:exe");
    expect(art.has(embeddedIconKey(rows[10]!))).toBe(false);

    const slowRow = { name: "slow.exe", is_dir: false, is_symlink: false, size: 42, mtime: 7 };
    icons.setWindow("1:local:/dirA:2", [slowRow], { tab: 1, generation: 2, scopeKey: "local:/dirA" });
    await drain();
    const otherRow = { name: "other.txt", is_dir: false, is_symlink: false, size: 10, mtime: 8 };
    icons.setWindow("1:local:/dirB:3", [otherRow], { tab: 1, generation: 3, scopeKey: "local:/dirB" });
    resolvePending(new Map([[embeddedIconKey(slowRow), "data:image/png;base64,STALE"]]));
    await settle();
    await drain();

    const afterNav = publish.mock.lastCall![0] as ReadonlyMap<string, FileTypeArt>;
    expect(afterNav.has(embeddedIconKey(slowRow))).toBe(false);
    expect(themedArt(afterNav.get(fileTypeKey(otherRow)))).toBe("data:image/png;base64,TYPE:txt");
  });

  it("does not request embedded icons when no local tab/generation context is supplied", async () => {
    const resolveEmbedded = vi.fn(() => Promise.resolve(new Map<string, string>()));
    const jobs = new Map<number, () => void>();
    let seq = 0;
    const icons = createFileTypeIcons({
      publish: vi.fn(),
      load: () => Promise.resolve({ resolveEmbedded }),
      schedule: (job) => { const id = ++seq; jobs.set(id, job); return () => { jobs.delete(id); }; },
    });
    icons.setWindow("remote", [{ name: "app.exe", is_dir: false, is_symlink: false, size: 1, mtime: 1 }]);
    for (let i = 0; i < 10 && jobs.size > 0; i++) {
      const next = jobs.entries().next().value;
      if (next) { jobs.delete(next[0]); next[1](); }
      await Promise.resolve();
      await Promise.resolve();
    }
    expect(resolveEmbedded).not.toHaveBeenCalled();
  });
});
