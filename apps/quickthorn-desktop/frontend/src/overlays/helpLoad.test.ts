import { describe, expect, it, vi } from "vitest";

import type { CommandInfo } from "../generated/api";
import { HelpRegistryLoader, type HelpLoadState } from "./helpLoad";

function command(id: string): CommandInfo {
  return { id, title: id, category: "Ui", bindings: [], args_schema: {} };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("HelpRegistryLoader", () => {
  it("reports loading, then the loaded registry", async () => {
    const states: HelpLoadState[] = [];
    const loader = new HelpRegistryLoader({
      load: async () => [command("file.copy")],
      onChange: (state) => states.push(state),
    });
    await loader.request();
    expect(states.map((state) => state.kind)).toEqual(["loading", "ready"]);
    expect(loader.state()).toEqual({ kind: "ready", commands: [command("file.copy")] });
  });

  it("reports a failure with its message and recovers on retry", async () => {
    let attempt = 0;
    const states: HelpLoadState[] = [];
    const loader = new HelpRegistryLoader({
      load: async () => {
        attempt += 1;
        if (attempt === 1) throw new Error("bridge refused");
        return [command("file.copy")];
      },
      onChange: (state) => states.push(state),
    });
    await loader.request();
    expect(loader.state()).toEqual({ kind: "error", message: "bridge refused" });
    await loader.request();
    expect(states.map((state) => state.kind)).toEqual([
      "loading",
      "error",
      "loading",
      "ready",
    ]);
  });

  it("keeps a successful empty registry distinct from a failure", async () => {
    const loader = new HelpRegistryLoader({
      load: async () => [],
      onChange: vi.fn(),
    });
    await loader.request();
    expect(loader.state()).toEqual({ kind: "ready", commands: [] });
  });

  it("never lets an older request overwrite a newer one", async () => {
    const first = deferred<CommandInfo[]>();
    const second = deferred<CommandInfo[]>();
    const pending = [first, second];
    const loader = new HelpRegistryLoader({
      load: () => pending.shift()!.promise,
      onChange: vi.fn(),
    });
    const firstRun = loader.request();
    const secondRun = loader.request();
    second.resolve([command("second")]);
    await secondRun;
    expect(loader.state()).toEqual({ kind: "ready", commands: [command("second")] });
    first.resolve([command("first")]);
    await firstRun;
    expect(loader.state()).toEqual({ kind: "ready", commands: [command("second")] });
  });

  it("never updates a dismissed dialog", async () => {
    const gate = deferred<CommandInfo[]>();
    const onChange = vi.fn();
    const loader = new HelpRegistryLoader({ load: () => gate.promise, onChange });
    const run = loader.request();
    expect(onChange).toHaveBeenCalledTimes(1);
    loader.dispose();
    gate.resolve([command("file.copy")]);
    await run;
    expect(onChange).toHaveBeenCalledTimes(1);
    expect(loader.state()).toEqual({ kind: "loading" });
  });
});
