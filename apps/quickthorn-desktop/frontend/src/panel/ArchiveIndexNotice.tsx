import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { query } from "../api";
import type { ArchiveIndexStatus } from "../generated/api";

export function ArchiveIndexNotice(props: { targets: readonly string[]; read?: typeof query; listingBusy?: () => boolean }) {
  const [status, setStatus] = createSignal<ArchiveIndexStatus>();
  createEffect(() => {
    const targets = props.targets;
    const read = props.read ?? query;
    setStatus(undefined);
    let stopped = false;
    let timer: ReturnType<typeof setTimeout> | undefined;
    onCleanup(() => { stopped = true; clearTimeout(timer); });
    async function refresh(paths: readonly string[]) {
      for (const archive of paths) {
        const result = await read({ ArchiveIndexStatus: { archive } }).catch(() => undefined);
        if (stopped) return;
        if (!result || !("ArchiveIndexStatus" in result) || result.ArchiveIndexStatus === "NotIndexed") continue;
        const index = result.ArchiveIndexStatus;
        setStatus(index);
        if ("Building" in index) timer = setTimeout(() => void refresh([archive]), 150);
        return;
      }
      setStatus(undefined);
      if (paths.length > 0 && props.listingBusy?.()) timer = setTimeout(() => void refresh(paths), 150);
    }
    void refresh(targets);
  });

  const building = () => { const index = status(); return index && typeof index === "object" && "Building" in index ? index.Building : undefined; };
  const hasUdf = () => { const index = status(); return index && typeof index === "object" && "Ready" in index && index.Ready.udf_present; };
  return <>
    <Show when={building()}>{progress => (
      <div class="panel__archive-notice" role="status" data-testid="archive-index-progress">
        <div class="panel__archive-index">
          <span class="panel__listing-spinner" aria-hidden="true" />
          <span>Indexing archive…{progress().compressed_total > 0 ? ` ${Math.floor(100 * progress().compressed_read / progress().compressed_total)}%` : ""}</span>
        </div>
      </div>
    )}</Show>
    <Show when={hasUdf()}>
      <p class="panel__archive-notice" role="status" data-testid="archive-udf-notice">This image also has a UDF file system that Quickthorn does not read; some files may be missing.</p>
    </Show>
  </>;
}
