/**
 * workspace-find-redesign task 3.3 — result rows from core pages.
 *
 * Pure pieces the rows are built from:
 * - `relativeHitLocation` — a hit's parent relative to the root it was found
 *   under, taken from the SUBMITTED query's resolved roots (never the draft),
 *   the longest containing root winning when roots nest;
 * - `nameEllipsisParts` — where a long name gives way: the head truncates,
 *   the extension stays, cut only on grapheme boundaries so multibyte names
 *   (CJK, emoji, combining marks) never break mid-character; the match
 *   highlight is carried into both parts.
 *
 * And the controller's side: rows come from `Query::FindResults` pages of at
 * most `FIND_WINDOW_LEN` hits, addressed by the session `Query::FindStatus`
 * reports; the cursor and Jump name hits by stable id within that session
 * (`find.set_cursor` / `find.jump {session, hit}`), never by row offset.
 */
import { describe, expect, it } from "vitest";

import type { Command, Query } from "../generated/api";
import {
  FIND_WINDOW_LEN,
  createFindController,
  nameEllipsisParts,
  relativeHitLocation,
} from "./find";
import { findBackend } from "./findTestBackend";

describe("relativeHitLocation", () => {
  it("names the parent relative to the root the hit was found under", () => {
    expect(relativeHitLocation("/search/a/b/x.txt", ["/search"])).toBe("a/b");
    expect(relativeHitLocation("/search/x.txt", ["/search"])).toBe(".");
    expect(relativeHitLocation("/search/a/x.txt", ["/search/"])).toBe("a");
  });

  it("uses the longest submitted root that contains the hit", () => {
    const roots = ["/search", "/search/a"];
    expect(relativeHitLocation("/search/a/b/x.txt", roots)).toBe("b");
    // Discriminating: order does not decide, depth does.
    expect(relativeHitLocation("/search/a/b/x.txt", [...roots].reverse())).toBe("b");
    expect(relativeHitLocation("/search/c/x.txt", roots)).toBe("c");
  });

  it("does not treat a mere string prefix as an ancestor", () => {
    expect(relativeHitLocation("/search-old/a/x.txt", ["/search"])).toBe("/search-old/a");
  });

  it("falls back to the absolute parent outside every root or without roots", () => {
    expect(relativeHitLocation("/elsewhere/a/x.txt", ["/search"])).toBe("/elsewhere/a");
    expect(relativeHitLocation("/elsewhere/a/x.txt", [])).toBe("/elsewhere/a");
  });

  it("handles a filesystem root, Windows separators and multibyte folders", () => {
    expect(relativeHitLocation("/search/a/x.txt", ["/"])).toBe("search/a");
    expect(relativeHitLocation("C:\\data\\sub\\x.txt", ["C:\\data"])).toBe("sub");
    expect(relativeHitLocation("/search/日本語/資料/ファイル.txt", ["/search"])).toBe("日本語/資料");
    expect(relativeHitLocation("/srv/😀 emoji/x.txt", ["/srv"])).toBe("😀 emoji");
  });
});

function joined(parts: { text: string }[]): string {
  return parts.map((part) => part.text).join("");
}

describe("nameEllipsisParts", () => {
  it("keeps the extension whole and lets the head truncate", () => {
    const parts = nameEllipsisParts("a-very-long-report-name-2026.pdf", null);
    expect(joined(parts.head)).toBe("a-very-long-report-name-2026");
    expect(joined(parts.tail)).toBe(".pdf");
  });

  it("has no tail for names without a usable extension", () => {
    expect(joined(nameEllipsisParts("Makefile", null).tail)).toBe("");
    expect(joined(nameEllipsisParts(".gitignore", null).tail)).toBe("");
    expect(joined(nameEllipsisParts("trailing.", null).tail)).toBe("");
    // An over-long "extension" is part of the name, not a tail to protect.
    expect(joined(nameEllipsisParts("notes.this-is-not-an-extension", null).tail)).toBe("");
  });

  it("never splits a grapheme: emoji, CJK and combining marks survive whole", () => {
    for (const name of [
      "家族の写真-👨‍👩‍👧‍👦.jpeg",
      "résumé-final.docx",
      "cafe\u0301 menu.txt",
      "ファイル名がとても長い日本語の名前.md",
    ]) {
      const parts = nameEllipsisParts(name, null);
      expect(joined(parts.head) + joined(parts.tail)).toBe(name);
      // No lone surrogate at the cut, and the tail starts at the dot.
      expect(joined(parts.head)).not.toMatch(/[\uD800-\uDBFF]$/);
      expect(joined(parts.tail).startsWith(".")).toBe(true);
    }
    const family = nameEllipsisParts("👨‍👩‍👧‍👦.jpeg", null);
    expect(joined(family.head)).toBe("👨‍👩‍👧‍👦");
  });

  it("carries a match highlight across the cut", () => {
    // "report.pdf" with the match "rt.p" spanning head and tail.
    const parts = nameEllipsisParts("report.pdf", { start: 4, end: 8 });
    expect(parts.head).toEqual([
      { text: "repo", mark: false },
      { text: "rt", mark: true },
    ]);
    expect(parts.tail).toEqual([
      { text: ".p", mark: true },
      { text: "df", mark: false },
    ]);
    const inside = nameEllipsisParts("logo-final.png", { start: 0, end: 4 });
    expect(inside.head).toEqual([
      { text: "logo", mark: true },
      { text: "-final", mark: false },
    ]);
    expect(inside.tail).toEqual([{ text: ".png", mark: false }]);
  });
});

function manyHits(count: number) {
  return Array.from({ length: count }, (_, index) => ({
    path: `/search/d${index % 4}/hit-${index}.txt`,
    size: 1000 + index,
  }));
}

function findResultsQueries(queries: Query[]) {
  return queries.flatMap((q) =>
    typeof q === "object" && "FindResults" in q ? [q.FindResults] : [],
  );
}

function executes(commands: Command[]) {
  return commands.flatMap((command) => {
    const call = (command as { Execute?: { id: string; args?: unknown } }).Execute;
    return call == null ? [] : [call];
  });
}

describe("controller rows come from bounded core pages", () => {
  it("reads status, then a FindResults page of the reported session, bounded to the window", async () => {
    const backend = findBackend({ hits: manyHits(120), session: 41 });
    const find = createFindController({ query: backend.query, dispatch: backend.dispatch });
    find.setOpen(true);
    find.setForm({ name: "hit", root: "/search" });
    await find.start();

    const pages = findResultsQueries(backend.queries);
    expect(pages.length).toBeGreaterThan(0);
    for (const page of pages) {
      expect(page.len).toBe(FIND_WINDOW_LEN);
      expect(page.session).toBe(41);
    }
    expect(backend.queries.some((q) => typeof q === "object" && "Find" in q)).toBe(false);
    const snap = find.snapshot();
    expect(snap.session).toBe(41);
    expect(snap.hits).toHaveLength(FIND_WINDOW_LEN);
    expect(snap.hits[0]).toMatchObject({ hit: 0, path: "/search/d0/hit-0.txt", name: "hit-0.txt" });
    expect(snap.total).toBe(120);
    expect(snap.query?.roots?.map((root) => root.path.text)).toEqual(["/search"]);

    await find.page(FIND_WINDOW_LEN);
    const last = findResultsQueries(backend.queries).at(-1)!;
    expect(last).toMatchObject({ offset: FIND_WINDOW_LEN, len: FIND_WINDOW_LEN, session: 41 });
    expect(find.snapshot().hits[0]!.hit).toBe(FIND_WINDOW_LEN);
  });

  it("jumps and moves the cursor by stable hit id within the session, not by row", async () => {
    const backend = findBackend({ hits: manyHits(120), session: 9 });
    const find = createFindController({ query: backend.query, dispatch: backend.dispatch });
    find.setOpen(true);
    find.setForm({ name: "hit", root: "/search" });
    await find.start();
    await find.page(FIND_WINDOW_LEN);
    const target = find.snapshot().hits[3]!;
    expect(target.hit).toBe(FIND_WINDOW_LEN + 3);

    backend.commands.length = 0;
    await find.setCursor(target.hit);
    expect(find.snapshot().cursorHit).toBe(target.hit);
    await find.jump(target.hit);
    expect(executes(backend.commands)).toEqual([
      { id: "find.set_cursor", args: { session: 9, hit: FIND_WINDOW_LEN + 3 } },
      { id: "find.jump", args: { session: 9, hit: FIND_WINDOW_LEN + 3 } },
    ]);
  });

  it("adopts core's result cursor when reopening a live session", async () => {
    const backend = findBackend({ hits: manyHits(8), live: true, cursor: 5, session: 3 });
    const find = createFindController({ query: backend.query, dispatch: backend.dispatch });
    await find.resume();
    expect(find.snapshot().cursorHit).toBe(5);
    expect(find.snapshot().hits.map((hit) => hit.hit)).toEqual([0, 1, 2, 3, 4, 5, 6, 7]);
  });

  it("forgets the previous search's cursor when a new search starts", async () => {
    const backend = findBackend({ hits: manyHits(8), session: 3 });
    const find = createFindController({ query: backend.query, dispatch: backend.dispatch });
    find.setOpen(true);
    find.setForm({ name: "hit", root: "/search" });
    await find.start();
    await find.setCursor(6);
    await find.start();
    expect(find.snapshot().cursorHit).toBeNull();
  });
});
