/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { ArchiveSettingsSection } from "./ArchiveSettingsSection";
import { searchSettings } from "./settingsSearch";
import { loadSettingsSnapshot, updateSettings } from "./setting-controls";

vi.mock("./setting-controls", () => ({ loadSettingsSnapshot: vi.fn(), updateSettings: vi.fn() }));
let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.replaceChildren(); vi.resetAllMocks(); });

it("finds the retention control by archive terms and writes the selected value and default", async () => {
  for (const word of ["password", "archive", "zip", "7z"]) {
    expect(searchSettings(word)).toContainEqual(expect.objectContaining({ id: "archive.remember_passwords", section: "archives" }));
  }
  vi.mocked(loadSettingsSnapshot).mockResolvedValue({} as never);
  vi.mocked(updateSettings)
    .mockResolvedValueOnce({ archive: { remember_passwords: "until_exit" } } as never)
    .mockResolvedValueOnce({ archive: { remember_passwords: "while_open" } } as never);
  dispose = render(() => createComponent(ArchiveSettingsSection, {}), document.body);
  await vi.waitFor(() => expect(document.querySelector("select")?.value).toBe("while_open"));
  expect(document.body.textContent).toContain("Passwords are kept only in memory and are never saved to disk.");
  const select = document.querySelector("select")!;
  select.value = "until_exit";
  select.dispatchEvent(new Event("change", { bubbles: true }));
  await vi.waitFor(() => expect(document.querySelector("button")?.disabled).toBe(false));
  expect(updateSettings).toHaveBeenCalledWith({ remember_passwords: "until_exit" });
  document.querySelector("button")!.click();
  await vi.waitFor(() => expect(select.value).toBe("while_open"));
  expect(updateSettings).toHaveBeenLastCalledWith({ remember_passwords: "while_open" });
});
