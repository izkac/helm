/** @vitest-environment jsdom */
import { afterEach, expect, it, vi } from "vitest";
import { createComponent } from "solid-js";
import { render } from "solid-js/web";
import { ArchiveIndexNotice } from "./ArchiveIndexNotice";

let dispose: (() => void) | undefined;
afterEach(() => { dispose?.(); document.body.replaceChildren(); });

it("shows the measured index percentage then the ISO-only UDF notice", async () => {
  const query = vi.fn()
    .mockResolvedValueOnce({ ArchiveIndexStatus: { Building: { compressed_read: 17, compressed_total: 50, members: 3 } } })
    .mockResolvedValue({ ArchiveIndexStatus: { Ready: { members: 15, udf_present: true } } });
  dispose = render(() => createComponent(ArchiveIndexNotice, { targets: ["/disc.iso"], read: query }), document.body);
  await vi.waitFor(() => expect(document.body.textContent).toContain("Indexing archive… 34%"));
  await vi.waitFor(() => expect(document.body.textContent).toContain("some files may be missing"));
  expect(document.body.textContent).not.toContain("Indexing archive");
  expect(query).toHaveBeenCalledWith({ ArchiveIndexStatus: { archive: "/disc.iso" } });
});
