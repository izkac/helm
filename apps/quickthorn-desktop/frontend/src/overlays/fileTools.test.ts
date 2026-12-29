import { describe, expect, it, vi } from "vitest";

import type {
  Command,
  FileInformation,
  FileSource,
  FileToolWindow,
  Query,
  QueryResult,
} from "../generated/api";
import {
  FILE_TOOL_PAGE_LEN,
  createFileToolController,
  describeFileInformation,
  metadataFieldText,
} from "./fileTools";

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((accept) => {
    resolve = accept;
  });
  return { promise, resolve };
}

const sourceA: FileSource = {
  source_id: 7,
  pane: "left",
  tab: 1,
  generation: 4,
  fallback_index: null,
};
const sourceB: FileSource = {
  source_id: 9,
  pane: "right",
  tab: 2,
  generation: 5,
  fallback_index: 3,
};

/**
 * Discriminating rows: the first carries full metadata, the second carries
 * none at all (probe failure), the third carries metadata whose optional
 * fields are explicitly null. A renderer that substitutes 0/epoch, or that
 * drops the whole page when one file failed, produces different values.
 */
const rowWithMetadata: FileInformation = {
  file: { name: "report.txt", path: "/p/report.txt", os_path: "/p/report.txt" },
  metadata: {
    kind: "File",
    size: 4096,
    modified: 1700000000,
    accessed: 1700000001,
    created: 1699999999,
    read_only: false,
    unix_mode: 0o644,
    link_target: null,
  },
  errors: [],
};
const rowThatFailed: FileInformation = {
  file: { name: "locked.bin", path: "/p/locked.bin", os_path: "/p/locked.bin" },
  metadata: null,
  errors: ["Permission denied reading metadata"],
};
const rowWithUnknownFields: FileInformation = {
  file: { name: "link", path: "/p/link", os_path: null },
  metadata: {
    kind: "Symlink",
    size: null,
    modified: null,
    accessed: null,
    created: null,
    read_only: null,
    unix_mode: null,
    link_target: "../target",
  },
  errors: [],
};

function window(partial: Partial<FileToolWindow>): QueryResult {
  return {
    FileTool: {
      applications: [],
      applications_unavailable: null,
      error: null,
      offset: 0,
      processed: 0,
      purpose: "Properties",
      request_id: 1,
      rows: [],
      state: "Ready",
      total: 0,
      ...partial,
    },
  };
}

interface HarnessOptions {
  source?: () => FileSource | null;
  startedTotal?: number;
  onChange?: () => void;
}

function harness(options: HarnessOptions = {}) {
  let nextRequestId = 10;
  const started: number[] = [];
  const dispatch = vi.fn(async (command: Command): Promise<QueryResult | null> => {
    if (typeof command === "object" && command !== null && "PrepareFileTool" in command) {
      const request_id = ++nextRequestId;
      started.push(request_id);
      return { FileToolStarted: { request_id, total: options.startedTotal ?? 0 } };
    }
    return null;
  });
  const query = vi.fn(async (_request: Query): Promise<QueryResult> => window({}));
  let live: FileSource | null = sourceA;
  const controller = createFileToolController({
    dispatch,
    query,
    source: options.source ?? (() => live),
    wait: async () => {},
    onChange: () => options.onChange?.(),
  });
  return {
    controller,
    dispatch,
    query,
    started,
    setSource: (next: FileSource | null) => {
      live = next;
    },
    prepares: () =>
      dispatch.mock.calls
        .map(([command]) => command)
        .filter((command) => typeof command === "object" && command !== null && "PrepareFileTool" in command),
  };
}

describe("Properties file-tool controller", () => {
  it("prepares the captured source and pages every window until the result is terminal", async () => {
    const h = harness({ startedTotal: 3 });
    const pages = [
      window({
        request_id: 11,
        purpose: "Properties",
        state: "Pending",
        rows: [rowWithMetadata],
        offset: 0,
        processed: 1,
        total: 3,
      }),
      window({
        request_id: 11,
        purpose: "Properties",
        state: "Ready",
        rows: [rowThatFailed, rowWithUnknownFields],
        offset: 1,
        processed: 3,
        total: 3,
      }),
    ];
    h.query.mockImplementation(async () => pages.shift() ?? window({ request_id: 11 }));

    await h.controller.open("Properties");

    expect(h.dispatch).toHaveBeenCalledWith({
      PrepareFileTool: { purpose: "Properties", source: sourceA },
    });
    expect(h.query.mock.calls.map(([request]) => request)).toEqual([
      { FileTool: { request_id: h.started[0], offset: 0, len: FILE_TOOL_PAGE_LEN } },
      { FileTool: { request_id: h.started[0], offset: 1, len: FILE_TOOL_PAGE_LEN } },
    ]);

    const snapshot = h.controller.snapshot();
    expect(snapshot.rows).toEqual([rowWithMetadata, rowThatFailed, rowWithUnknownFields]);
    expect(snapshot.loading).toBe(false);
    expect(snapshot.state).toBe("Ready");
    expect(snapshot.total).toBe(3);
    expect(snapshot.requestId).toBe(h.started[0]);
  });

  it("keeps one file's probe failure from hiding the other files' metadata", async () => {
    const h = harness({ startedTotal: 2 });
    h.query.mockResolvedValue(
      window({
        request_id: 11,
        state: "Ready",
        rows: [rowThatFailed, rowWithMetadata],
        processed: 2,
        total: 2,
      }),
    );

    await h.controller.open("Properties");

    const rows = h.controller.snapshot().rows;
    expect(rows).toHaveLength(2);
    expect(rows[0]?.errors).toEqual(rowThatFailed.errors);
    expect(rows[0]?.metadata ?? null).toBeNull();
    expect(rows[1]?.metadata).toEqual(rowWithMetadata.metadata);
  });

  it("shows a real loading state while the window is still Pending", async () => {
    const h = harness({ startedTotal: 1 });
    const pending = deferred<QueryResult>();
    const issued = deferred<void>();
    h.query.mockImplementationOnce(async () => {
      issued.resolve();
      return await pending.promise;
    });
    h.query.mockResolvedValue(
      window({ request_id: 11, state: "Ready", rows: [rowWithMetadata], processed: 1, total: 1 }),
    );

    const running = h.controller.open("Properties");
    await issued.promise;
    expect(h.controller.snapshot().loading).toBe(true);
    expect(h.controller.snapshot().rows).toEqual([]);

    pending.resolve(window({ request_id: 11, state: "Pending", rows: [], processed: 0, total: 1 }));
    await running;

    expect(h.controller.snapshot().loading).toBe(false);
    expect(h.controller.snapshot().rows).toEqual([rowWithMetadata]);
  });

  it("notifies the view while the request is still loading, not only once it settles", async () => {
    const seen: boolean[] = [];
    const pending = deferred<QueryResult>();
    const issued = deferred<void>();
    let controllerRef: { snapshot: () => { loading: boolean } } | null = null;
    const h = harness({
      startedTotal: 1,
      onChange: () => seen.push(controllerRef?.snapshot().loading ?? false),
    });
    controllerRef = h.controller;
    h.query.mockImplementationOnce(async () => {
      issued.resolve();
      return await pending.promise;
    });
    h.query.mockResolvedValue(
      window({ state: "Ready", rows: [rowWithMetadata], processed: 1, total: 1 }),
    );

    const running = h.controller.open("Properties");
    await issued.promise;
    // The view must have been told to re-read while `loading` was still true;
    // a single notification at the end can never render a loading state.
    expect(seen).toContain(true);

    const notificationsWhileLoading = seen.length;
    pending.resolve(window({ state: "Pending", rows: [], processed: 0, total: 1 }));
    await running;

    expect(seen.length).toBeGreaterThan(notificationsWhileLoading);
    expect(seen.at(-1)).toBe(false);
  });

  it("refuses to prepare when the pane has no rendered source", async () => {
    const h = harness();
    h.setSource(null);

    await h.controller.open("Properties");

    expect(h.prepares()).toEqual([]);
    expect(h.controller.snapshot().error).toMatch(/source/i);
    expect(h.controller.snapshot().loading).toBe(false);
  });

  it("surfaces a Failed window as a visible error instead of an empty dialog", async () => {
    const h = harness({ startedTotal: 1 });
    h.query.mockResolvedValue(
      window({
        request_id: 11,
        state: "Failed",
        error: "The metadata probe timed out",
        rows: [],
        total: 1,
      }),
    );

    await h.controller.open("Properties");

    expect(h.controller.snapshot().error).toBe("The metadata probe timed out");
    expect(h.controller.snapshot().state).toBe("Failed");
    expect(h.controller.snapshot().loading).toBe(false);
  });
});

describe("closing a file tool", () => {
  it("dispatches CloseFileTool and discards a window that arrives afterwards", async () => {
    const h = harness({ startedTotal: 2 });
    const late = deferred<QueryResult>();
    const issued = deferred<void>();
    h.query.mockImplementationOnce(async () => {
      issued.resolve();
      return await late.promise;
    });

    const running = h.controller.open("Properties");
    await issued.promise;
    const requestId = h.started[0];

    await h.controller.close();
    expect(h.dispatch).toHaveBeenCalledWith({ CloseFileTool: { request_id: requestId } });

    late.resolve(
      window({ request_id: requestId, state: "Ready", rows: [rowWithMetadata], processed: 2, total: 2 }),
    );
    await running;

    expect(h.controller.snapshot().rows).toEqual([]);
    expect(h.controller.snapshot().requestId).toBeNull();
    expect(h.controller.snapshot().loading).toBe(false);
  });

  it("never lets a closed request's late window write into a newer request's state", async () => {
    const h = harness({ startedTotal: 2 });
    const stale = deferred<QueryResult>();
    const issued = deferred<void>();
    h.query.mockImplementationOnce(async () => {
      issued.resolve();
      return await stale.promise;
    });

    const first = h.controller.open("Properties");
    await issued.promise;
    const staleRequest = h.started[0];
    await h.controller.close();

    h.query.mockResolvedValue(
      window({ state: "Ready", rows: [rowWithUnknownFields], processed: 1, total: 1 }),
    );
    await h.controller.open("Properties");
    const freshRequest = h.started[1];
    expect(freshRequest).not.toBe(staleRequest);

    stale.resolve(
      window({
        request_id: staleRequest,
        state: "Ready",
        rows: [rowWithMetadata, rowThatFailed],
        processed: 2,
        total: 2,
      }),
    );
    await first;

    expect(h.controller.snapshot().requestId).toBe(freshRequest);
    expect(h.controller.snapshot().rows).toEqual([rowWithUnknownFields]);
  });
});

describe("Open With file-tool controller", () => {
  it("lists installed applications and launches the captured request, not a newer selection", async () => {
    const h = harness({ startedTotal: 1 });
    const applications = [
      { id: "org.gnome.TextEditor", name: "Text Editor" },
      { id: "org.gimp.GIMP", name: "GIMP" },
    ];
    h.query.mockResolvedValue(
      window({
        purpose: "OpenWith",
        state: "Ready",
        applications,
        rows: [rowWithMetadata],
        processed: 1,
        total: 1,
      }),
    );

    await h.controller.open("OpenWith");
    const captured = h.controller.snapshot().requestId;
    expect(h.dispatch).toHaveBeenCalledWith({
      PrepareFileTool: { purpose: "OpenWith", source: sourceA },
    });
    expect(h.controller.snapshot().applications).toEqual(applications);
    expect(h.controller.snapshot().applicationsUnavailable).toBeNull();

    // The user changes selection / navigates before choosing an application.
    h.setSource(sourceB);
    h.query.mockResolvedValue(
      window({
        purpose: "OpenWith",
        state: "Launched",
        applications,
        rows: [rowWithMetadata],
        processed: 1,
        total: 1,
      }),
    );

    await h.controller.launch({ Installed: { id: "org.gimp.GIMP" } });

    expect(h.dispatch).toHaveBeenCalledWith({
      LaunchApplication: {
        application: { Installed: { id: "org.gimp.GIMP" } },
        request_id: captured,
      },
    });
    expect(h.prepares()).toHaveLength(1);
    expect(h.controller.snapshot().state).toBe("Launched");
  });

  it("states why suggestions are unavailable rather than showing an empty list", async () => {
    const h = harness({ startedTotal: 1 });
    h.query.mockResolvedValue(
      window({
        purpose: "OpenWith",
        state: "Ready",
        applications: [],
        applications_unavailable: "No desktop application database is available on this system",
        rows: [rowWithMetadata],
        processed: 1,
        total: 1,
      }),
    );

    await h.controller.open("OpenWith");

    expect(h.controller.snapshot().applications).toEqual([]);
    expect(h.controller.snapshot().applicationsUnavailable).toBe(
      "No desktop application database is available on this system",
    );
  });

  it("surfaces a failed launch as an error instead of silence", async () => {
    const h = harness({ startedTotal: 1 });
    h.query.mockResolvedValue(
      window({ purpose: "OpenWith", state: "Ready", rows: [rowWithMetadata], processed: 1, total: 1 }),
    );
    await h.controller.open("OpenWith");

    h.query.mockResolvedValue(
      window({
        purpose: "OpenWith",
        state: "Failed",
        error: "This file must first be copied locally before it can be opened",
        rows: [rowWithMetadata],
        processed: 1,
        total: 1,
      }),
    );
    await h.controller.launch({ Executable: { path: "/usr/bin/gimp" } });

    expect(h.controller.snapshot().error).toBe(
      "This file must first be copied locally before it can be opened",
    );
    expect(h.controller.snapshot().state).toBe("Failed");
  });
});

describe("honest metadata rendering", () => {
  it("renders an explicit unavailable marker instead of a fabricated zero or epoch", () => {
    expect(metadataFieldText(rowWithUnknownFields.metadata?.size ?? null, "size")).toBe("Unavailable");
    expect(metadataFieldText(rowWithUnknownFields.metadata?.modified ?? null, "time")).toBe(
      "Unavailable",
    );
    expect(metadataFieldText(rowWithUnknownFields.metadata?.read_only ?? null, "flag")).toBe(
      "Unavailable",
    );
    expect(metadataFieldText(0, "size")).toBe("0 bytes");
    expect(metadataFieldText(0, "time")).not.toBe("Unavailable");
    expect(metadataFieldText(false, "flag")).toBe("No");
    expect(metadataFieldText(rowWithMetadata.metadata?.size ?? null, "size")).toBe("4.0 KB (4,096 bytes)");
  });

  it("lists every property field, marking the ones the probe could not answer", () => {
    const described = describeFileInformation(rowWithUnknownFields);
    const byLabel = new Map(described.map((field) => [field.label, field.value]));

    expect(byLabel.get("Type")).toBe("Symlink");
    expect(byLabel.get("Link target")).toBe(rowWithUnknownFields.metadata?.link_target);
    for (const label of ["Size", "Modified", "Accessed", "Created", "Read-only", "Permissions"]) {
      expect(byLabel.get(label), `${label} must be explicit about being unavailable`).toBe(
        "Unavailable",
      );
    }
  });

  it("marks every field unavailable when the probe returned no metadata at all", () => {
    const described = describeFileInformation(rowThatFailed);

    expect(described.length).toBeGreaterThan(0);
    expect(described.every((field) => field.value === "Unavailable")).toBe(true);
  });

  it("reports the answered fields for a fully probed file", () => {
    const byLabel = new Map(
      describeFileInformation(rowWithMetadata).map((field) => [field.label, field.value]),
    );
    const metadata = rowWithMetadata.metadata!;

    expect(byLabel.get("Type")).toBe(metadata.kind);
    expect(byLabel.get("Size")).toBe("4.0 KB (4,096 bytes)");
    expect(byLabel.get("Read-only")).toBe("No");
    expect(byLabel.get("Permissions")).toBe(metadata.unix_mode!.toString(8).padStart(4, "0"));
    expect(byLabel.get("Modified")).toBe(metadataFieldText(metadata.modified!, "time"));
    expect(byLabel.get("Modified")).not.toBe("Unavailable");
  });
});
