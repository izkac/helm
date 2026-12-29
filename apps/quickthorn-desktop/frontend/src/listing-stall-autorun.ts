/** Rendered product-loop driver for `QUICKTHORN_UI_AUTORUN=listing-stall`. */
import { invoke } from "@tauri-apps/api/core";

import {
  paneCancelTestId,
  paneProgressTestId,
  paneRetryTestId,
  paneRowsTestId,
} from "./panel/paneTestIds";

interface ListingStallObservation {
  indicatorAppeared: boolean;
  cancelAppeared: boolean;
  cancelled: boolean;
  retryAppeared: boolean;
  rowCount: number;
}

const sleep = (ms: number) => new Promise((resolve) => setTimeout(resolve, ms));
const byTestId = <T extends Element>(testId: string) =>
  document.querySelector<T>(`[data-testid="${testId}"]`);

async function waitFor<T>(read: () => T | null, timeoutMs = 30_000): Promise<T | null> {
  const deadline = performance.now() + timeoutMs;
  let value = read();
  while (value == null && performance.now() < deadline) {
    await sleep(50);
    value = read();
  }
  return value;
}

export async function listingStallAutorunRequested(): Promise<boolean> {
  try {
    return await invoke<boolean>("listing_stall_autorun_requested");
  } catch {
    return false;
  }
}

export async function releaseListingStallFault(): Promise<boolean> {
  return invoke<boolean>("release_listing_stall_fault");
}

async function report(observed: ListingStallObservation): Promise<void> {
  await invoke("report_listing_stall_result", { result: observed }).catch((error: unknown) => {
    console.error("could not deliver the listing-stall autorun result", error);
  });
}

/** Observe and activate the same controls a person sees in the left pane. */
export async function runListingStallAutorun(): Promise<void> {
  const observed: ListingStallObservation = {
    indicatorAppeared: false,
    cancelAppeared: false,
    cancelled: false,
    retryAppeared: false,
    rowCount: 0,
  };

  const progress = await waitFor(() =>
    byTestId<HTMLElement>(paneProgressTestId("left"))
  );
  observed.indicatorAppeared = progress != null;

  const cancel = await waitFor(() =>
    byTestId<HTMLButtonElement>(paneCancelTestId("left"))
  );
  observed.cancelAppeared = cancel != null;
  if (cancel == null) {
    await report(observed);
    return;
  }
  cancel.click();

  const cancelledStatus = await waitFor(() => {
    const status = byTestId<HTMLElement>("pane-left-status");
    return status?.textContent?.toLowerCase().includes("cancelled") ? status : null;
  });
  observed.cancelled = cancelledStatus != null;

  const retry = await waitFor(() =>
    byTestId<HTMLButtonElement>(paneRetryTestId("left"))
  );
  observed.retryAppeared = retry != null;
  if (retry == null || !(await releaseListingStallFault())) {
    await report(observed);
    return;
  }
  retry.click();

  const rows = await waitFor(() => {
    const rowList = byTestId<HTMLElement>(paneRowsTestId("left"));
    const rendered = rowList?.querySelectorAll('[role="option"]') ?? [];
    return rendered.length > 0 ? rendered : null;
  });
  observed.rowCount = rows?.length ?? 0;
  await report(observed);
}
