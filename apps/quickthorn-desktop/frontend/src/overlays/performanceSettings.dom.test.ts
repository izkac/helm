/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { PerformanceSettingsSection } from "./PerformanceSettingsSection";
import { searchSettings } from "./settingsSearch";
import { loadSettingsSnapshot, updateSettings } from "./setting-controls";

vi.mock("./setting-controls", () => ({ loadSettingsSnapshot: vi.fn(), updateSettings: vi.fn() }));
let dispose: (() => void) | undefined;
afterEach(() => {
  dispose?.();
  document.body.replaceChildren();
  vi.resetAllMocks();
});

it("finds performance settings by plain keywords and saves write_mode, ntfs_mft_scan, and resets", async () => {
  for (const word of ["fast", "speed", "turbo", "staging", "performance.write_mode"]) {
    expect(searchSettings(word)).toContainEqual(
      expect.objectContaining({ id: "performance.write_mode", section: "performance" }),
    );
  }
  for (const word of ["ntfs", "mft", "space usage", "performance.ntfs_mft_scan"]) {
    expect(searchSettings(word)).toContainEqual(
      expect.objectContaining({ id: "performance.ntfs_mft_scan", section: "performance" }),
    );
  }

  vi.mocked(loadSettingsSnapshot).mockResolvedValue({
    performance: { write_mode: "safe", ntfs_mft_scan: false },
  } as never);
  vi.mocked(updateSettings)
    .mockResolvedValueOnce({ performance: { write_mode: "fast", ntfs_mft_scan: false } } as never)
    .mockResolvedValueOnce({ performance: { write_mode: "fast", ntfs_mft_scan: true } } as never)
    .mockResolvedValueOnce({ performance: { write_mode: "safe", ntfs_mft_scan: true } } as never);

  dispose = render(() => createComponent(PerformanceSettingsSection, {}), document.body);
  await vi.waitFor(() => expect(document.querySelector("select")?.value).toBe("safe"));

  const select = document.querySelector("select")!;
  select.value = "fast";
  select.dispatchEvent(new Event("change", { bubbles: true }));
  await vi.waitFor(() => expect(select.value).toBe("fast"));
  expect(updateSettings).toHaveBeenCalledWith({ performance: { write_mode: "fast" } });

  const checkbox = document.querySelector<HTMLInputElement>("input[type='checkbox']")!;
  checkbox.checked = true;
  checkbox.dispatchEvent(new Event("change", { bubbles: true }));
  await vi.waitFor(() => expect(checkbox.checked).toBe(true));
  expect(updateSettings).toHaveBeenCalledWith({ performance: { ntfs_mft_scan: true } });

  const resetWriteMode = document.querySelector<HTMLButtonElement>(
    "button[aria-label='Reset write mode to default']",
  )!;
  expect(resetWriteMode.disabled).toBe(false);
  resetWriteMode.click();
  await vi.waitFor(() => expect(select.value).toBe("safe"));
  expect(updateSettings).toHaveBeenLastCalledWith({ performance: { write_mode: "safe" } });
});
