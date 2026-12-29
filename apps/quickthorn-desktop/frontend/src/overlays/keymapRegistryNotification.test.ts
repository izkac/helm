import { beforeEach, describe, expect, it, vi } from "vitest";

import type { CommandInfo, KeymapPreset } from "../generated/api";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const { KeymapEditorController } = await import("./keymap");

const command: CommandInfo = {
  id: "file.copy",
  title: "Copy",
  category: "File",
  bindings: ["F5"],
  args_schema: {},
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

function settings(preset: KeymapPreset) {
  return {
    Settings: {
      ui: { first_run_seen: true, theme: "system" },
      keymap: { preset },
      tools: { editor: "" },
      viewer: { default_mode: "auto", wrap_f3: false, wrap_quick_view: false },
      panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
      safety: { confirm_permanent_delete: true },
    },
  };
}

function controllerWith(onRegistryChange: () => void) {
  return new KeymapEditorController({
    onCommandsChange: () => undefined,
    onHighlightChange: () => undefined,
    onArmedChange: () => undefined,
    onResetAllArmedChange: () => undefined,
    onRebound: () => undefined,
    onPresetHighlightChange: () => undefined,
    onPresetApplied: () => undefined,
    onError: () => undefined,
    onRegistryChange,
  });
}

beforeEach(() => {
  queryMock.mockReset();
  dispatchMock.mockReset();
});

describe("shared registry notification ordering", () => {
  const mutations: Array<{
    name: string;
    prepare?: (controller: InstanceType<typeof KeymapEditorController>) => void;
    dispatchResult: unknown;
    run: (controller: InstanceType<typeof KeymapEditorController>) => Promise<void>;
  }> = [
    {
      name: "rebind",
      prepare: (controller) => controller.arm(),
      dispatchResult: { KeymapRebound: { displaced: [] } },
      run: (controller) =>
        controller.captureKeydown({
          key: "q",
          ctrlKey: true,
          altKey: false,
          shiftKey: false,
        }),
    },
    { name: "unbind", dispatchResult: null, run: (controller) => controller.unbind("F5") },
    { name: "reset one", dispatchResult: null, run: (controller) => controller.resetChord("F5") },
    {
      name: "reset all",
      prepare: (controller) => controller.requestResetAll(),
      dispatchResult: null,
      run: (controller) => controller.confirmResetAll(),
    },
  ];

  it.each(mutations)(
    "notifies once after $name write succeeds even when the private Commands reload fails",
    async ({ prepare, dispatchResult, run }) => {
      queryMock
        .mockResolvedValueOnce({ Commands: [command] })
        .mockRejectedValueOnce(new Error("Commands reload failed"));
      dispatchMock.mockResolvedValueOnce(dispatchResult);
      const onRegistryChange = vi.fn();
      const controller = controllerWith(onRegistryChange);
      await controller.setQuery("");
      prepare?.(controller);

      await run(controller);

      expect(onRegistryChange).toHaveBeenCalledTimes(1);
    },
  );

  it("notifies once after a preset write when the private Commands reload fails", async () => {
    const storedPreset: KeymapPreset = "vanilla-tc";
    queryMock
      .mockResolvedValueOnce(settings(storedPreset))
      .mockRejectedValueOnce(new Error("Commands reload failed"));
    dispatchMock.mockResolvedValueOnce(null);
    const onRegistryChange = vi.fn();
    const controller = controllerWith(onRegistryChange);
    controller.initializePreset("quickthorn-default");

    await controller.selectPreset(1);

    expect(onRegistryChange).toHaveBeenCalledTimes(1);
  });

  it("notifies for preset A success while B is pending even when B later fails", async () => {
    const writeA = deferred<null>();
    const writeB = deferred<null>();
    dispatchMock
      .mockImplementationOnce(() => writeA.promise)
      .mockImplementationOnce(() => writeB.promise);
    queryMock
      .mockResolvedValueOnce(settings("vanilla-tc"))
      .mockResolvedValueOnce({ Commands: [command] });
    const onRegistryChange = vi.fn();
    const controller = controllerWith(onRegistryChange);
    controller.initializePreset("quickthorn-default");

    const presetA = controller.selectPreset(1);
    const presetB = controller.selectPreset(0);
    writeA.resolve(null);
    await flush();

    expect(onRegistryChange).toHaveBeenCalledTimes(1);

    writeB.reject(new Error("preset B refused"));
    await Promise.all([presetA, presetB]);
    expect(onRegistryChange).toHaveBeenCalledTimes(1);
  });

  it("does not notify when the core write fails", async () => {
    queryMock.mockResolvedValueOnce({ Commands: [command] });
    dispatchMock.mockRejectedValueOnce(new Error("write refused"));
    const onRegistryChange = vi.fn();
    const controller = controllerWith(onRegistryChange);
    await controller.setQuery("");

    await controller.unbind("F5");

    expect(onRegistryChange).not.toHaveBeenCalled();
  });
});
