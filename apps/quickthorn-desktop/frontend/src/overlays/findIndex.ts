import type {
  ApiErrorKind, FindCoverage, FindIndexBackend, FindIndexFallbackReason,
  FindIndexFreshness, FindIndexProbe, FindIndexStatus, FindQueryInfo, FindRoot, Query,
} from "../generated/api";
import { displayPath } from "../nativePath";
import type { FindQueryFn } from "./find";

export const INDEX_SETTING_LABEL = "Fast name search with the system index";
export const INDEX_SETTING_HELP = "Name searches on this computer's drives use the system index when it covers them, and results may miss files changed since the index last updated.";

export function indexBackendName(backend?: FindIndexBackend | null): string {
  switch (backend) {
    case "everything": return "Everything";
    case "spotlight": return "Spotlight";
    case "plocate":
    case "mlocate": return "locate";
    default: return "the system index";
  }
}

function freshnessLabel(freshness: FindIndexFreshness): string {
  if (freshness.kind === "live") return "live";
  const minutes = Math.max(0, Math.floor((Date.now() - freshness.unix_ms) / 60_000));
  if (minutes === 0) return "updated just now";
  return `updated ${minutes < 60 ? minutes + " min" : Math.floor(minutes / 60) + " h"} ago`;
}

export function indexAvailabilityLabel(probe: FindIndexProbe): string {
  const name = indexBackendName(probe.backend);
  const availability = probe.availability;
  if (availability.kind === "available") return `${name} available · ${freshnessLabel(availability.freshness)}`;
  const reason = {
    no_backend: "This platform has no system index",
    not_installed: `${name} is not installed`,
    not_running: `${name} is not running`,
    database_missing: `The ${name} database is missing`,
    database_unreadable: `The ${name} database cannot be read`,
    ipc_refused: `Could not connect to ${name}`,
    unsupported_version: `This version of ${name} is unsupported`,
    timeout: `${name} did not respond in time`,
  }[availability.reason];
  return `${reason}. ${availability.fix}`;
}

export async function readFindIndexStatus(query: FindQueryFn, roots: FindRoot[] = []): Promise<FindIndexStatus> {
  // The dialog caps custom roots at FIND_MAX_ROOTS. Generated types express that bound as a tuple union.
  type WireRoots = Extract<Query, { FindIndexStatus: unknown }>["FindIndexStatus"]["roots"];
  const result = await query({ FindIndexStatus: { roots: roots as WireRoots } });
  if (!("FindIndexStatus" in result)) throw new Error("Index availability could not be read.");
  return result.FindIndexStatus;
}

export function indexFallbackLabel(reason: FindIndexFallbackReason): string {
  return {
    setting_off: "Folder search selected",
    no_backend: "This platform has no system index",
    backend_unavailable: "The system index was unavailable",
    root_not_local: "The folder is not local",
    root_not_covered: "The index does not cover this folder",
    coverage_unknown: "Index coverage could not be checked",
    criteria_not_supported: "The index cannot answer these criteria",
    probe_timeout: "The system index did not respond in time",
    index_query_failed: "The system index could not finish the search",
    index_limit_reached: "The index candidate limit was reached",
  }[reason];
}

export function isIndexUnavailable(kind: ApiErrorKind): kind is Extract<ApiErrorKind, { IndexUnavailable: unknown }> {
  return typeof kind === "object" && "IndexUnavailable" in kind;
}

export function hasIndexResults(coverage: FindCoverage | null | undefined): boolean {
  return coverage?.roots?.some((root) => root.source?.kind === "index") ?? false;
}

export function findSourceLabels(coverage: FindCoverage | null | undefined, query: FindQueryInfo | null | undefined): string[] {
  return (coverage?.roots ?? []).flatMap((root, index) => {
    const path = query?.roots?.[index]?.path.text ?? (index === 0 ? query?.root.text : undefined);
    const location = (coverage?.roots?.length ?? 0) > 1 && path ? `${displayPath(path)} · ` : "";
    const source = root.source;
    if (source?.kind === "index") {
      const backend = indexBackendName(source.backend);
      const stale = source.stale_entries ?? 0;
      return [[
        `${location}From the ${backend} index · ${freshnessLabel(source.freshness)}`,
        ...(source.omissions ?? []),
        ...(stale > 0 ? [`${stale} stale ${stale === 1 ? "entry" : "entries"}`] : []),
        ...(source.limited ? ["Partial coverage (index candidate limit reached)"] : []),
      ].join(" · ")];
    }
    const reason = root.fallback_reason;
    if (!source && !reason) return [];
    if (reason == null || reason === "setting_off") return [`${location}Folder scan`];
    if (reason === "criteria_not_supported" && query?.max_depth === 0) return [`${location}Folder scan · This folder only`];
    return [`${location}Searched folders: ${indexFallbackLabel(reason)}`];
  });
}
