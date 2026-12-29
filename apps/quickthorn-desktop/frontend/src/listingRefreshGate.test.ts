import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { createSingleFlightTrailingRequest } from "./listingRefreshGate";

function deferred() {
  let resolve!: () => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<void>((onResolve, onReject) => {
    resolve = onResolve;
    reject = onReject;
  });
  return { promise, reject, resolve };
}

const settle = async () => {
  await Promise.resolve();
  await Promise.resolve();
};

describe("listing workspace refresh gate", () => {
  it("turns a pending burst into one trailing refresh", async () => {
    const first = deferred();
    const trailing = deferred();
    const scheduled = [first, trailing];
    const started: typeof scheduled = [];
    const request = createSingleFlightTrailingRequest(() => {
      const refresh = scheduled[started.length]!;
      started.push(refresh);
      return refresh.promise;
    });

    request();
    for (const _event of ["updated", "invalidated", "streamed", "updated"]) request();
    expect(started).toEqual([first]);

    first.resolve();
    await settle();
    expect(started).toEqual([first, trailing]);

    trailing.resolve();
    await settle();
    expect(started).toEqual(scheduled);
  });

  it("lets requests during the trailing refresh queue one more", async () => {
    const first = deferred();
    const trailing = deferred();
    const afterTrailing = deferred();
    const scheduled = [first, trailing, afterTrailing];
    const started: typeof scheduled = [];
    const request = createSingleFlightTrailingRequest(() => {
      const refresh = scheduled[started.length]!;
      started.push(refresh);
      return refresh.promise;
    });

    request();
    request();
    first.resolve();
    await settle();
    expect(started).toEqual([first, trailing]);

    request();
    request();
    trailing.resolve();
    await settle();
    expect(started).toEqual(scheduled);

    afterTrailing.resolve();
    await settle();
  });

  it.each(["success", "failure"] as const)("accepts a new request after %s", async (outcome) => {
    const first = deferred();
    const recovered = deferred();
    const scheduled = [first, recovered];
    const started: typeof scheduled = [];
    const unhandled: unknown[] = [];
    const recordUnhandled = (reason: unknown) => unhandled.push(reason);
    process.on("unhandledRejection", recordUnhandled);
    try {
      const request = createSingleFlightTrailingRequest(() => {
        const refresh = scheduled[started.length]!;
        started.push(refresh);
        return refresh.promise;
      });

      request();
      if (outcome === "success") first.resolve();
      else first.reject(new Error("fixture refresh failed"));
      await settle();

      request();
      expect(started).toEqual(scheduled);
      recovered.resolve();
      await settle();
      await new Promise<void>((resolve) => setImmediate(resolve));
      expect(unhandled).toEqual([]);
    } finally {
      process.off("unhandledRejection", recordUnhandled);
    }
  });
});

describe("main listing invalidation wiring", () => {
  const source = readFileSync(new URL("./main.tsx", import.meta.url), "utf8");
  const start = source.indexOf("void onListingInvalidated((tab) => {");
  const end = source.indexOf("\n    });", start);
  const handler = source.slice(start, end).replace(/\s+/g, "");

  it("keeps per-event invalidation and routes workspace refresh through the gate", () => {
    expect(source).toContain("const requestListingWorkspaceRefresh = createSingleFlightTrailingRequest(() => refetch());");
    expect(handler).toContain("setStale(tab,(n)=>n+1);");
    expect(handler).toContain("confirmDeleteGate.noteListingInvalidated(tab);");
    expect(handler).toContain("requestListingWorkspaceRefresh();");
    expect(handler).not.toContain("voidrefetch();");
  });
});
