import { beforeEach, describe, expect, it, vi } from "vitest";

import type { SettingsSnapshot } from "../generated/api";

const queryMock = vi.fn();
const dispatchMock = vi.fn();
vi.mock("../api", () => ({
  query: (...args: unknown[]) => queryMock(...args),
}));
vi.mock("../coreCommandGateway", () => ({
  dispatch: (...args: unknown[]) => dispatchMock(...args),
}));

const {
  loadSettingsSnapshot,
  SettingChoiceController,
  SettingTextController,
  SettingToggleController,
  settingsWritesSettled,
  updateSettings,
} = await import("./setting-controls");

/** Shape-complete `SettingsSnapshot` fixture — same idiom as
 *  `appearance.test.ts`'s. Every caller overrides only what it varies, so an
 *  expected value is always read back out of this fixture rather than
 *  retyped. */
function settingsFixture(overrides: Partial<SettingsSnapshot> = {}): SettingsSnapshot {
  return {
    ui: { first_run_seen: true, theme: "system" },
    keymap: { preset: "quickthorn-default" },
    tools: { editor: "" },
    viewer: { default_mode: "auto", maximized_f3: false, wrap_f3: false, wrap_quick_view: false },
    panel: { show_hidden: false, sort_key: "Name", sort_direction: "Asc" },
    safety: { confirm_permanent_delete: true, confirm_trash: true },
    ...overrides,
  };
}

/** A promise whose resolution this test controls — the only way to observe
 *  what a control displays *while* a write is still in flight. */
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** Let every already-resolved microtask run. */
function flush(): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, 0));
}

beforeEach(() => {
  queryMock.mockReset();
  dispatchMock.mockReset();
  dispatchMock.mockResolvedValue(null);
});

describe("loadSettingsSnapshot", () => {
  it("returns the whole snapshot Query::Settings answers", async () => {
    const fixture = settingsFixture({ tools: { editor: "nvim" } });
    queryMock.mockResolvedValueOnce({ Settings: fixture });

    await expect(loadSettingsSnapshot()).resolves.toEqual(fixture);
    expect(queryMock).toHaveBeenCalledWith("Settings");
  });

  it("rejects when the bridge answers a different query", async () => {
    queryMock.mockResolvedValueOnce({ Hotlist: [] });

    await expect(loadSettingsSnapshot()).rejects.toThrow(/expected a Settings result/);
  });
});

describe("settingsWritesSettled", () => {
  // Closing Settings right after a switch was flipped re-read the old value:
  // the function-key bar stayed on screen although it was now hidden.
  it("waits for a write that is still under way", async () => {
    const write = deferred<null>();
    dispatchMock.mockReturnValueOnce(write.promise);
    queryMock.mockResolvedValue({ Settings: settingsFixture() });
    const update = updateSettings({ fn_bar_hidden: true });
    let settled = false;
    const waiting = settingsWritesSettled().then(() => (settled = true));
    await flush();
    expect(settled).toBe(false);
    write.resolve(null);
    await waiting;
    await update;
    expect(settled).toBe(true);
  });

  it("does not fail when the write is refused", async () => {
    const write = deferred<null>();
    dispatchMock.mockReturnValueOnce(write.promise);
    const update = updateSettings({ fn_bar_hidden: true }).catch(() => "refused");
    const waiting = settingsWritesSettled();
    write.reject(new Error("read-only"));
    await expect(waiting).resolves.toBeUndefined();
    expect(await update).toBe("refused");
  });
});

describe("updateSettings", () => {
  it("dispatches only the fields it was given, then re-reads the store", async () => {
    const stored = settingsFixture({ tools: { editor: "vi" } });
    queryMock.mockResolvedValueOnce({ Settings: stored });

    const snapshot = await updateSettings({ editor: "nvim" });

    // One UpdateSettings carries every field as optional (ADR-0048), so a
    // control sends only its own: nothing else may appear in the payload.
    expect(dispatchMock).toHaveBeenCalledWith({ UpdateSettings: { editor: "nvim" } });
    // Discriminating: the re-query fixture differs from what was written, so
    // a version that returned its own argument reads back "nvim" and fails.
    expect(snapshot.tools.editor).toBe("vi");
    expect(snapshot).toEqual(stored);
  });
});

/** Records what a `SettingChoiceController` reports, without solid-js. */
function recordChoice<T extends string>() {
  let highlightIndex = -1;
  let applied: T | null = null;
  let errorMessage: string | null = null;
  return {
    highlightIndex: () => highlightIndex,
    applied: () => applied,
    errorMessage: () => errorMessage,
    callbacks: {
      onHighlightChange: (index: number) => {
        highlightIndex = index;
      },
      onApplied: (value: T) => {
        applied = value;
      },
      onError: (message: string | null) => {
        errorMessage = message;
      },
    },
  };
}

const CHOICES = [
  { id: "auto" as const, label: "Auto" },
  { id: "text" as const, label: "Text" },
  { id: "hex" as const, label: "Hex" },
];

describe("SettingChoiceController", () => {
  it("moves the highlight synchronously — three presses land three positions down, not one", () => {
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    const write = vi.fn(() => new Promise<never>(() => {})); // never settles
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks);
    controller.initialize("auto");
    expect(controller.highlightIndex()).toBe(0);

    controller.move(1);
    controller.move(1);

    // Discriminating: a highlight derived from the async round trip reads the
    // same stale index twice and lands on 1.
    expect(controller.highlightIndex()).toBe(2);
    expect(recorder.highlightIndex()).toBe(2);
  });

  it("clamps at both ends of its own option list", () => {
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    const write = vi.fn(() => new Promise<never>(() => {}));
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks);
    controller.initialize("hex");
    expect(controller.highlightIndex()).toBe(CHOICES.length - 1);

    controller.move(5);
    expect(controller.highlightIndex()).toBe(CHOICES.length - 1);
    controller.move(-99);
    expect(controller.highlightIndex()).toBe(0);
  });

  it("settles the highlight onto what the store actually holds, not what was picked", async () => {
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    // The store refuses "hex" and keeps "text" — discriminating: the stored
    // value differs from both the picked value and the initial one.
    const write = vi.fn(async () => "text" as const);
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks);
    controller.initialize("auto");

    await controller.select(2); // "hex"

    expect(write).toHaveBeenCalledWith("hex");
    expect(controller.highlightIndex()).toBe(1);
    expect(recorder.highlightIndex()).toBe(1);
    expect(recorder.applied()).toBe("text");
  });

  it("reverts the highlight to the stored value when the write is refused, and shows the reason", async () => {
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    const write = vi.fn(() => Promise.reject(new Error("invalid value `hex`")));
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks);
    controller.initialize("auto");

    await controller.select(2); // "hex" — refused

    // The whole point of task 6.1: a refused value must never stay displayed
    // as the selected one. Discriminating: the refused index (2) differs from
    // the stored one (0).
    expect(controller.highlightIndex()).toBe(0);
    expect(recorder.highlightIndex()).toBe(0);
    expect(recorder.errorMessage()).toMatch(/invalid value/);
    expect(recorder.applied()).toBeNull();
  });

  it("does not let a slow earlier write clobber a newer keystroke", async () => {
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    const first = deferred<"auto" | "text" | "hex">();
    const second = deferred<"auto" | "text" | "hex">();
    const writes = [first.promise, second.promise];
    let call = 0;
    const write = vi.fn(() => writes[call++]!);
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks);
    controller.initialize("auto");

    void controller.select(1); // "text"
    void controller.select(2); // "hex" — issued before the first settles

    // The first write settles *after* the second was issued, reporting the
    // value that was current then. It must not drag the highlight back.
    first.resolve("text");
    await flush();
    expect(controller.highlightIndex()).toBe(2);

    second.resolve("hex");
    await flush();
    expect(controller.highlightIndex()).toBe(2);
    expect(recorder.applied()).toBe("hex");
  });

  it("an older success and a newer refusal settle on what the store holds, not on a stale value — refusal first", async () => {
    // D2. The generation guard alone got this wrong: the refusal reverted to
    // a `#storedIndex` the still-in-flight older write was about to change,
    // and that older write's own settle was then discarded for being stale.
    // The display ended up on a value that was neither stored nor picked.
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    const first = deferred<"auto" | "text" | "hex">();
    const second = deferred<"auto" | "text" | "hex">();
    const writes = [first.promise, second.promise];
    let call = 0;
    const write = vi.fn(() => writes[call++]!);
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks);
    controller.initialize("auto");

    void controller.select(1); // "text" — succeeds, slowly
    void controller.select(2); // "hex" — refused, resolves first

    second.reject(new Error("invalid value `hex` for key `viewer.default_mode`"));
    await flush();
    expect(recorder.errorMessage()).toMatch(/invalid value/);
    // The refusal defers rather than reverting: write 1 is still running, and
    // reverting now would flick the highlight onto index 0 — a value that is
    // already out of date — before correcting itself a moment later.
    // Discriminating: 2 is the user's pick, 0 the value a premature revert
    // would show.
    expect(controller.highlightIndex()).toBe(2);

    first.resolve("text");
    await flush();

    // Discriminating: index 1 ("text", what the store holds) is neither the
    // refused pick (2) nor the pre-write value (0) the old code reverted to.
    expect(controller.highlightIndex()).toBe(1);
    expect(recorder.highlightIndex()).toBe(1);
    expect(recorder.applied()).toBe("text");
  });

  it("an older success and a newer refusal settle on what the store holds — success first", async () => {
    // The other resolution order of the same interleaving: the older write's
    // settle must not clobber the newer keystroke while that keystroke's own
    // write is still in flight, and the refusal that follows must land on the
    // value the older write actually stored, not on the pre-write one.
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    const first = deferred<"auto" | "text" | "hex">();
    const second = deferred<"auto" | "text" | "hex">();
    const writes = [first.promise, second.promise];
    let call = 0;
    const write = vi.fn(() => writes[call++]!);
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks);
    controller.initialize("auto");

    void controller.select(1); // "text" — succeeds first
    void controller.select(2); // "hex" — refused, resolves second

    first.resolve("text");
    await flush();
    // Still on the user's latest pick: the older settle must not drag it back.
    expect(controller.highlightIndex()).toBe(2);

    second.reject(new Error("invalid value `hex` for key `viewer.default_mode`"));
    await flush();

    // Discriminating: 1 ("text") — the old code reverted to 0.
    expect(controller.highlightIndex()).toBe(1);
    expect(recorder.applied()).toBe("text");
    expect(recorder.errorMessage()).toMatch(/invalid value/);
  });

  it("an older round trip returning last does not overwrite newer knowledge of the store", async () => {
    // D5. `stored` is that generation's own `Query::Settings` re-query, and
    // write 1's re-query can race write 2's dispatch — Tauri runs concurrent
    // command invocations on separate tasks and a settings write does
    // blocking file I/O. So write 1 can read the pre-write-2 store and return
    // *last*, carrying an answer that is stale rather than merely late.
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    const first = deferred<"auto" | "text" | "hex">();
    const second = deferred<"auto" | "text" | "hex">();
    const writes = [first.promise, second.promise];
    let call = 0;
    const write = vi.fn(() => writes[call++]!);
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks);
    controller.initialize("auto");

    void controller.select(1); // "text"
    void controller.select(2); // "hex"

    second.resolve("hex");
    await flush();
    expect(controller.highlightIndex()).toBe(2);
    expect(recorder.applied()).toBe("hex");

    first.resolve("text"); // the stale older read, arriving last
    await flush();

    // Discriminating: the highlighted row said "hex" while the "Stored:" line
    // said "text" — the screen saying two different things at once, which is
    // the exact symptom the original keymap finding was filed for.
    expect(recorder.applied()).toBe("hex");
    expect(controller.highlightIndex()).toBe(2);
  });

  it("a refusal after a stale older round trip reverts to what the store really holds", async () => {
    // The same interleaving as above, then a third pick that is refused: the
    // revert reads the controller's idea of the stored value, so a stale
    // overwrite of that idea resurfaces as the original spec violation —
    // a refusal settling the display on a value the store does not hold.
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    const first = deferred<"auto" | "text" | "hex">();
    const second = deferred<"auto" | "text" | "hex">();
    const third = deferred<"auto" | "text" | "hex">();
    const writes = [first.promise, second.promise, third.promise];
    let call = 0;
    const write = vi.fn(() => writes[call++]!);
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks);
    controller.initialize("auto");

    void controller.select(1); // "text"
    void controller.select(2); // "hex"
    second.resolve("hex");
    await flush();
    first.resolve("text"); // stale, arrives last
    await flush();

    void controller.select(0); // "auto" — refused
    third.reject(new Error("invalid value `auto` for key `viewer.default_mode`"));
    await flush();

    // Discriminating: index 2 ("hex") is what the store holds; index 1
    // ("text") is the stale older read, and index 0 the refused pick.
    expect(controller.highlightIndex()).toBe(2);
    expect(recorder.highlightIndex()).toBe(2);
    expect(recorder.errorMessage()).toMatch(/invalid value/);
  });

  it("a refusal that deferred to an in-flight older write still leaves the display on the stored value", async () => {
    // The refusal defers when another write is outstanding (that is what D2
    // required). The write it deferred to must then settle the display even
    // though its own result is too old to be believed — otherwise the refused
    // value stays on screen with nothing left to correct it.
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    const first = deferred<"auto" | "text" | "hex">();
    const second = deferred<"auto" | "text" | "hex">();
    const third = deferred<"auto" | "text" | "hex">();
    const writes = [first.promise, second.promise, third.promise];
    let call = 0;
    const write = vi.fn(() => writes[call++]!);
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks);
    controller.initialize("auto");

    void controller.select(1); // "text" — slow, returns last
    void controller.select(2); // "hex" — returns first and settles
    second.resolve("hex");
    await flush();
    expect(controller.highlightIndex()).toBe(2);

    void controller.select(0); // "auto" — refused while write 1 is still out
    third.reject(new Error("invalid value `auto` for key `viewer.default_mode`"));
    await flush();
    // Deferred: write 1 is still running, so the refusal only reports.
    expect(recorder.errorMessage()).toMatch(/invalid value/);

    first.resolve("text");
    await flush();

    // Discriminating: 0 is the refused pick left stranded on screen; 2 is
    // what the store holds.
    expect(controller.highlightIndex()).toBe(2);
    expect(recorder.highlightIndex()).toBe(2);
  });

  it("runs onSettled only for the write that actually landed", async () => {
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    const settled: string[] = [];
    const write = vi.fn(async (value: "auto" | "text" | "hex") => value);
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks, (v) => {
      settled.push(v);
    });
    controller.initialize("auto");

    await controller.select(1);
    expect(settled).toEqual(["text"]);

    const failing = new SettingChoiceController(
      CHOICES,
      () => Promise.reject(new Error("refused")),
      recorder.callbacks,
      (v) => {
        settled.push(v);
      },
    );
    failing.initialize("auto");
    await failing.select(1);
    expect(settled).toEqual(["text"]);
  });

  it("confirmHighlighted re-affirms the current highlight rather than a stale one", async () => {
    const recorder = recordChoice<(typeof CHOICES)[number]["id"]>();
    const write = vi.fn(async (value: "auto" | "text" | "hex") => value);
    const controller = new SettingChoiceController(CHOICES, write, recorder.callbacks);
    controller.initialize("auto");

    controller.move(1);
    await controller.confirmHighlighted();

    expect(write).toHaveBeenLastCalledWith("text");
    expect(controller.highlightIndex()).toBe(1);
  });
});

/** Records what a `SettingToggleController` reports. */
function recordToggle() {
  let value: boolean | null = null;
  let errorMessage: string | null = null;
  return {
    value: () => value,
    errorMessage: () => errorMessage,
    callbacks: {
      onValueChange: (next: boolean) => {
        value = next;
      },
      onError: (message: string | null) => {
        errorMessage = message;
      },
    },
  };
}

describe("SettingToggleController", () => {
  it("flips its own state synchronously, before the write resolves", () => {
    const recorder = recordToggle();
    const write = vi.fn(() => new Promise<boolean>(() => {}));
    const controller = new SettingToggleController(write, recorder.callbacks);
    controller.initialize(false);

    void controller.toggle();

    // Discriminating: a checked state derived from the async round trip is
    // still false here, which is the miniature of the same lag defect.
    expect(controller.value()).toBe(true);
    expect(recorder.value()).toBe(true);
    expect(write).toHaveBeenCalledWith(true);
  });

  it("settles on what the store holds, not what was asked for", async () => {
    const recorder = recordToggle();
    // Store refuses the flip and keeps `false`.
    const write = vi.fn(async () => false);
    const controller = new SettingToggleController(write, recorder.callbacks);
    controller.initialize(false);

    await controller.toggle();

    expect(controller.value()).toBe(false);
    expect(recorder.value()).toBe(false);
  });

  it("reverts to the stored value when the write is refused, and shows the reason", async () => {
    const recorder = recordToggle();
    const write = vi.fn(() => Promise.reject(new Error("settings store is read-only")));
    const controller = new SettingToggleController(write, recorder.callbacks);
    controller.initialize(true);

    await controller.toggle();

    expect(controller.value()).toBe(true);
    expect(recorder.value()).toBe(true);
    expect(recorder.errorMessage()).toMatch(/read-only/);
  });

  it("an older successful toggle and a newer refused one settle on the stored value", async () => {
    // D2 in the toggle: the refusal reverted to `#stored`, which the older
    // in-flight write was about to change from false to true.
    const recorder = recordToggle();
    const first = deferred<boolean>();
    const second = deferred<boolean>();
    const writes = [first.promise, second.promise];
    let call = 0;
    const write = vi.fn(() => writes[call++]!);
    const controller = new SettingToggleController(write, recorder.callbacks);
    controller.initialize(false);

    void controller.set(true); // succeeds slowly — the store ends up `true`
    void controller.set(false); // refused, resolves first

    second.reject(new Error("settings store is read-only"));
    await flush();
    first.resolve(true);
    await flush();
    expect(write).toHaveBeenNthCalledWith(1, true);
    expect(write).toHaveBeenNthCalledWith(2, false);

    // Discriminating: `true` is the stored value; the old code showed
    // `false`, which is neither stored nor the last accepted write.
    expect(controller.value()).toBe(true);
    expect(recorder.value()).toBe(true);
    expect(recorder.errorMessage()).toMatch(/read-only/);
  });

  it("a refused toggle waits for an in-flight older write instead of reverting to a value about to change", async () => {
    // Covers the refusal path's `isQuiet` deferral in the toggle: the stored
    // value the revert would use is stale while an older write is still out.
    const recorder = recordToggle();
    const first = deferred<boolean>();
    const second = deferred<boolean>();
    const writes = [first.promise, second.promise];
    let call = 0;
    const write = vi.fn(() => writes[call++]!);
    const controller = new SettingToggleController(write, recorder.callbacks);
    controller.initialize(false);

    void controller.set(true); // write 1 — slow, will store `true`
    void controller.set(true); // write 2 — refused, resolves first

    second.reject(new Error("settings store is read-only"));
    await flush();
    // Discriminating: `true` is the user's state; `false` is the stale
    // stored value a premature revert would snap the checkbox back to.
    expect(controller.value()).toBe(true);
    expect(recorder.value()).toBe(true);

    first.resolve(true);
    await flush();
    expect(controller.value()).toBe(true);
  });

  it("an older round trip returning last does not overwrite newer knowledge, as a later refusal reveals", async () => {
    // D5 in the toggle. The stale overwrite is invisible until something
    // reads `#stored` back — which is exactly what a refusal's revert does.
    const recorder = recordToggle();
    const first = deferred<boolean>();
    const second = deferred<boolean>();
    const third = deferred<boolean>();
    const writes = [first.promise, second.promise, third.promise];
    let call = 0;
    const write = vi.fn(() => writes[call++]!);
    const controller = new SettingToggleController(write, recorder.callbacks);
    controller.initialize(true);

    void controller.set(true); // write 1 — returns last, having read `true`
    void controller.set(false); // write 2 — returns first; the store is now false
    second.resolve(false);
    await flush();
    first.resolve(true); // stale older read
    await flush();
    expect(controller.value()).toBe(false);

    void controller.set(true); // refused
    third.reject(new Error("settings store is read-only"));
    await flush();

    // Discriminating: `false` is what the store holds; `true` is both the
    // refused value and the stale older read, so the two failure modes are
    // indistinguishable from each other but distinct from the right answer.
    expect(controller.value()).toBe(false);
    expect(recorder.value()).toBe(false);
  });
});

/** Records what a `SettingTextController` reports. */
function recordText() {
  let draft = "";
  let stored = "";
  let errorMessage: string | null = null;
  return {
    draft: () => draft,
    stored: () => stored,
    errorMessage: () => errorMessage,
    callbacks: {
      onDraftChange: (value: string) => {
        draft = value;
      },
      onStoredChange: (value: string) => {
        stored = value;
      },
      onError: (message: string | null) => {
        errorMessage = message;
      },
    },
  };
}

describe("SettingTextController", () => {
  it("tracks typing synchronously and writes nothing until submitted", () => {
    const recorder = recordText();
    const write = vi.fn(async (value: string) => value);
    const controller = new SettingTextController(write, recorder.callbacks);
    controller.initialize("");

    controller.setDraft("nv");
    controller.setDraft("nvim");

    expect(controller.draft()).toBe("nvim");
    expect(recorder.draft()).toBe("nvim");
    expect(write).not.toHaveBeenCalled();
  });

  it("shows the stored value after a submit the store coerced", async () => {
    const recorder = recordText();
    // The store trims the value — discriminating: what comes back differs
    // from what was submitted.
    const write = vi.fn(async () => "nvim");
    const controller = new SettingTextController(write, recorder.callbacks);
    controller.initialize("");

    controller.setDraft("  nvim  ");
    await controller.submit();

    expect(write).toHaveBeenCalledWith("  nvim  ");
    expect(controller.draft()).toBe("nvim");
    expect(controller.stored()).toBe("nvim");
    expect(recorder.stored()).toBe("nvim");
  });

  it("reverts the draft to the stored value when the write is refused", async () => {
    const recorder = recordText();
    const write = vi.fn(() => Promise.reject(new Error("cannot write settings.toml")));
    const controller = new SettingTextController(write, recorder.callbacks);
    controller.initialize("vi");

    controller.setDraft("nvim");
    await controller.submit();

    // Discriminating: the refused draft ("nvim") differs from the stored
    // value ("vi"), so a controller that left the draft alone fails here.
    expect(controller.draft()).toBe("vi");
    expect(recorder.draft()).toBe("vi");
    expect(recorder.errorMessage()).toMatch(/cannot write settings.toml/);
  });

  it("keeps characters typed while a submit is in flight", async () => {
    // D1. The window here is a full Tauri IPC + settings.toml write +
    // Query::Settings re-query, so "kept typing after Enter" is ordinary use,
    // not a race. The settle used to overwrite the draft unconditionally.
    const recorder = recordText();
    const pending = deferred<string>();
    const write = vi.fn(() => pending.promise);
    const controller = new SettingTextController(write, recorder.callbacks);
    controller.initialize("vi");

    controller.setDraft("emacs");
    void controller.submit();
    controller.setDraft("nano"); // the user keeps typing

    pending.resolve("emacs");
    await flush();

    // Discriminating: "nano" is neither the submitted value nor the stored
    // one, so only "the settle left the newer keystrokes alone" produces it.
    expect(controller.draft()).toBe("nano");
    expect(recorder.draft()).toBe("nano");
    // The "Stored:" line still learns what the store holds — that is what
    // satisfies the spec rule; only the draft overwrite is conditional.
    expect(controller.stored()).toBe("emacs");
    expect(recorder.stored()).toBe("emacs");
  });

  it("does not wipe a correction typed while a refused submit was in flight", async () => {
    // The refusal path was the worse half: type a bad value, hit Enter, start
    // correcting it, and the refusal landed and threw the correction away —
    // back to the *old stored* value.
    const recorder = recordText();
    const pending = deferred<string>();
    const write = vi.fn(() => pending.promise);
    const controller = new SettingTextController(write, recorder.callbacks);
    controller.initialize("vi");

    controller.setDraft("emcas");
    void controller.submit();
    controller.setDraft("emacs"); // fixing the typo while the write is out

    pending.reject(new Error("no such editor `emcas`"));
    await flush();

    // Discriminating: "emacs" differs from both the submitted "emcas" and the
    // stored "vi" the old code reverted to.
    expect(controller.draft()).toBe("emacs");
    expect(recorder.draft()).toBe("emacs");
    expect(recorder.errorMessage()).toMatch(/no such editor/);
  });

  it("a refused submit waits for an in-flight older submit instead of reverting the input", async () => {
    // Covers the refusal path's `isQuiet` deferral in the text field.
    const recorder = recordText();
    const first = deferred<string>();
    const second = deferred<string>();
    const writes = [first.promise, second.promise];
    let call = 0;
    const write = vi.fn(() => writes[call++]!);
    const controller = new SettingTextController(write, recorder.callbacks);
    controller.initialize("vi");

    controller.setDraft("emacs");
    void controller.submit(); // write 1 — slow, will store "emacs"
    controller.setDraft("nano");
    void controller.submit(); // write 2 — refused, resolves first

    second.reject(new Error("no such editor `nano`"));
    await flush();

    // Discriminating: "nano" is what the user is looking at; "vi" is the
    // stale stored value a premature revert would put back in the input.
    expect(controller.draft()).toBe("nano");
    expect(recorder.draft()).toBe("nano");
    expect(recorder.errorMessage()).toMatch(/no such editor/);
  });

  it("an older submit returning last does not overwrite the newer stored value", async () => {
    // D5 in the text field: the "Stored:" line is fed by `onStoredChange`,
    // so a stale older read lands straight on screen.
    const recorder = recordText();
    const first = deferred<string>();
    const second = deferred<string>();
    const writes = [first.promise, second.promise];
    let call = 0;
    const write = vi.fn(() => writes[call++]!);
    const controller = new SettingTextController(write, recorder.callbacks);
    controller.initialize("vi");

    controller.setDraft("emacs");
    void controller.submit(); // write 1 — returns last, having read "emacs"
    controller.setDraft("nano");
    void controller.submit(); // write 2 — returns first; the store holds "nano"

    second.resolve("nano");
    await flush();
    expect(controller.stored()).toBe("nano");

    first.resolve("emacs"); // stale older read
    await flush();

    // Discriminating: three distinct values — "nano" (stored), "emacs" (the
    // stale read) and "vi" (the pre-write value).
    expect(controller.stored()).toBe("nano");
    expect(recorder.stored()).toBe("nano");
    expect(controller.draft()).toBe("nano");
  });

  it("empty means 'use the environment' and is a submittable value, not a no-op", async () => {
    const recorder = recordText();
    const write = vi.fn(async () => "");
    const controller = new SettingTextController(write, recorder.callbacks);
    controller.initialize("nvim");

    controller.setDraft("");
    await controller.submit();

    expect(write).toHaveBeenCalledWith("");
    expect(controller.stored()).toBe("");
  });
});
