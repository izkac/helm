/** @vitest-environment jsdom */
import { createSignal } from "solid-js";
import { render } from "solid-js/web";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Query, QueryResult } from "../generated/api";
import type { FilePreviewController } from "./filePreview";
import { RichPreview } from "./DocumentPreview";
import { richKind } from "./richPreview";

const disposers: (() => void)[] = [];

afterEach(() => {
  for (const dispose of disposers.splice(0)) dispose();
  document.body.innerHTML = "";
});

function stubController(query: (q: Query) => Promise<QueryResult>): FilePreviewController {
  return {
    query,
    source: "quick-view",
  } as unknown as FilePreviewController;
}

async function flush(): Promise<void> {
  for (let i = 0; i < 6; i += 1) {
    await Promise.resolve();
  }
}

describe("developer rich previews (task 4.2)", () => {
  it("prefers core-advertised rich_preview over filename guesses", () => {
    expect(richKind("/.env.example", null, "key-value")).toBe("key-value");
    expect(richKind("/pkg.json", null, "formatted-text")).toBe("formatted-text");
    expect(richKind("/main.rs", null, null)).toBeNull();
    expect(richKind("/data.csv", null, null)).toBe("table");
  });

  it("renders structured key-value sections, comments, and unmasked typed values", async () => {
    const query = vi.fn(async (): Promise<QueryResult> => ({
      ViewerDocumentPreview: {
        kind: "key-value",
        preview: {
          status: "ready",
          value: {
            format: "dotenv",
            sections: [
              {
                title: "server",
                items: [
                  { kind: "comment", text: "Local config" },
                  { kind: "entry", line: 2, key: "PORT", value: "4000", value_kind: "number" },
                  { kind: "entry", line: 3, key: "URL", value: "http://localhost:4000", value_kind: "url" },
                  { kind: "entry", line: 4, key: "EMPTY", value: "", value_kind: "empty" },
                ],
              },
            ],
          },
        },
      },
    }));
    const host = document.createElement("div");
    document.body.append(host);
    const fallback = vi.fn();
    disposers.push(
      render(
        () =>
          RichPreview({
            kind: "key-value",
            path: "/.env",
            controller: stubController(query),
            prefix: "qv",
            fallback,
          }),
        host,
      ),
    );
    await flush();

    expect(fallback).not.toHaveBeenCalled();
    const kvRoot = host.querySelector('[data-testid="qv-key-value"]');
    expect(kvRoot).not.toBeNull();
    expect(kvRoot!.textContent).toContain("server");
    expect(kvRoot!.textContent).toContain("Local config");
    expect(kvRoot!.textContent).toContain("PORT");
    expect(kvRoot!.textContent).toContain("4000");
    expect(kvRoot!.textContent).toContain("http://localhost:4000");
  });

  it("renders formatted JSON/XML with syntax classes and reports raw-text fallback", async () => {
    const query = vi.fn(async (): Promise<QueryResult> => ({
      ViewerDocumentPreview: {
        kind: "formatted-text",
        preview: {
          status: "ready",
          value: {
            language: "json",
            lines: ["{", '  "port": 4000', "}"],
            spans: [
              { start: 4, end: 10, kind: "key" },
              { start: 10, end: 11, kind: "operator" },
              { start: 12, end: 16, kind: "number" },
            ],
          },
        },
      },
    }));
    const host = document.createElement("div");
    document.body.append(host);
    const fallback = vi.fn();
    disposers.push(
      render(
        () =>
          RichPreview({
            kind: "formatted-text",
            path: "/pkg.json",
            controller: stubController(query),
            prefix: "qv",
            fallback,
          }),
        host,
      ),
    );
    await flush();

    const formatted = host.querySelector('[data-testid="qv-formatted"]');
    expect(formatted).not.toBeNull();
    expect(formatted!.querySelector(".file-preview__seg--key")?.textContent).toBe('"port"');
    expect(formatted!.querySelector(".file-preview__seg--number")?.textContent).toBe("4000");

    const fallbackQuery = vi.fn(async (): Promise<QueryResult> => ({
      ViewerDocumentPreview: {
        kind: "formatted-text",
        preview: { status: "raw-text", value: "formatted-too-large" },
      },
    }));
    const host2 = document.createElement("div");
    document.body.append(host2);
    const fallback2 = vi.fn();
    disposers.push(
      render(
        () =>
          RichPreview({
            kind: "formatted-text",
            path: "/huge.json",
            controller: stubController(fallbackQuery),
            prefix: "qv2",
            fallback: fallback2,
          }),
        host2,
      ),
    );
    await flush();
    expect(fallback2).toHaveBeenCalledWith("Formatted preview unavailable (formatted-too-large)");
  });

  it("cancels an in-flight key-value preview when Quick View retargets to another file", async () => {
    let resolveFirst!: (value: QueryResult) => void;
    const firstPromise = new Promise<QueryResult>((resolve) => {
      resolveFirst = resolve;
    });
    const query = vi
      .fn<(q: Query) => Promise<QueryResult>>()
      .mockReturnValueOnce(firstPromise)
      .mockResolvedValueOnce({
        ViewerDocumentPreview: {
          kind: "key-value",
          preview: {
            status: "ready",
            value: {
              format: "dotenv",
              sections: [
                {
                  items: [{ kind: "entry", line: 1, key: "SECOND", value: "ok", value_kind: "plain" }],
                },
              ],
            },
          },
        },
      });

    const [path, setPath] = createSignal("/.env");
    const host = document.createElement("div");
    document.body.append(host);
    disposers.push(
      render(
        () =>
          RichPreview({
            kind: "key-value",
            get path() {
              return path();
            },
            controller: stubController(query),
            prefix: "qv",
            fallback: () => {},
          }),
        host,
      ),
    );

    setPath("/.env.example");
    await flush();
    resolveFirst({
      ViewerDocumentPreview: {
        kind: "key-value",
        preview: {
          status: "ready",
          value: {
            format: "dotenv",
            sections: [
              {
                items: [{ kind: "entry", line: 1, key: "STALE_FIRST", value: "nope", value_kind: "plain" }],
              },
            ],
          },
        },
      },
    });
    await flush();

    const text = host.textContent ?? "";
    expect(text).toContain("SECOND");
    expect(text).not.toContain("STALE_FIRST");
  });

  it("ignores non-path controller ticks and keeps pending state when a cancelled query finishes first", async () => {
    let resolveFirst!: (value: QueryResult) => void;
    let resolveSecond!: (value: QueryResult) => void;
    const firstPromise = new Promise<QueryResult>((resolve) => {
      resolveFirst = resolve;
    });
    const secondPromise = new Promise<QueryResult>((resolve) => {
      resolveSecond = resolve;
    });
    const query = vi
      .fn<(q: Query) => Promise<QueryResult>>()
      .mockReturnValueOnce(firstPromise)
      .mockReturnValueOnce(secondPromise);

    const [tick, setTick] = createSignal(0);
    const [path, setPath] = createSignal("/.env");
    const host = document.createElement("div");
    document.body.append(host);
    disposers.push(
      render(
        () =>
          RichPreview({
            kind: "key-value",
            get path() {
              tick();
              return path();
            },
            controller: stubController(query),
            prefix: "qv",
            fallback: () => {},
          }),
        host,
      ),
    );

    // Same-path controller refresh (e.g. wrap toggle) must not re-fetch or wipe state.
    setTick(1);
    setTick(2);
    await flush();
    expect(query).toHaveBeenCalledTimes(1);

    // Retarget to a new file; first query settles before second query completes.
    setPath("/.env.prod");
    await flush();
    expect(query).toHaveBeenCalledTimes(2);

    resolveFirst({
      ViewerDocumentPreview: {
        kind: "key-value",
        preview: {
          status: "ready",
          value: { format: "dotenv", sections: [{ items: [] }] },
        },
      },
    });
    await flush();
    expect(host.textContent).toContain("Loading preview");

    resolveSecond({
      ViewerDocumentPreview: {
        kind: "key-value",
        preview: {
          status: "ready",
          value: {
            format: "dotenv",
            sections: [
              { items: [{ kind: "entry", line: 1, key: "PROD", value: "1", value_kind: "number" }] },
            ],
          },
        },
      },
    });
    await flush();
    expect(host.textContent).toContain("PROD");
    expect(host.textContent).not.toContain("Loading preview");
  });
});
