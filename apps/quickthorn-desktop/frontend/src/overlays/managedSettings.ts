import { query } from "../api";
import { dispatch } from "../coreCommandGateway";
import type {
  ManagedConfigEdit,
  ManagedScheduleState,
  ManagedSettingValue,
  ManagedSettingsSnapshot,
} from "../generated/api";
import type { SettingsSearchEntry } from "./settingsSearch";

export const ADD_MANAGED_LOCATION = "managed.add-location";
export const SCHEDULE_DAILY_SETTING = "schedule.daily";

export type ManagedSettingsTab = "locations" | "automation" | "tools" | "protection";

export function tabForManagedSetting(settingId: string): ManagedSettingsTab {
  if (settingId === SCHEDULE_DAILY_SETTING || settingId.startsWith("kind.")) {
    return "automation";
  }
  if (
    settingId === "managed.tools-heading"
    || settingId === "profiles"
    || settingId.startsWith("profiles.")
    || settingId.startsWith("sessions.")
  ) {
    return "tools";
  }
  if (settingId.startsWith("policy.") || settingId.startsWith("local.policy.")) {
    return "protection";
  }
  return "locations";
}

export function locationIdForSetting(settingId: string): string | undefined {
  const rootMatch = /^root\.([^.]+)\./.exec(settingId);
  if (rootMatch) return rootMatch[1];
  const pathMatch = /^paths\.([^.]+)$/.exec(settingId);
  if (pathMatch) return pathMatch[1];
  const stopMatch = /^managed\.stop(?:\.cancel)?\.([^.]+)$/.exec(settingId);
  if (stopMatch) return stopMatch[1];
  return undefined;
}

const BYTE_UNITS: ReadonlyArray<readonly [string, number]> = [
  ["T", 1024 ** 4],
  ["G", 1024 ** 3],
  ["M", 1024 ** 2],
  ["K", 1024],
];

/** Format a stored byte threshold back into a compact editable string (e.g. 10G, 500M). */
export function formatByteThreshold(bytes: unknown): string {
  if (typeof bytes !== "number" || !Number.isFinite(bytes) || bytes <= 0) return "";
  for (const [suffix, unit] of BYTE_UNITS) {
    if (bytes >= unit && bytes % unit === 0) {
      return `${bytes / unit}${suffix}`;
    }
  }
  return String(Math.round(bytes));
}

export function autoPurgeLabel(quarantineDays?: number): string {
  if (quarantineDays === undefined) return "Delete set-aside folders permanently";
  if (quarantineDays === 0) return "Delete set-aside folders immediately (0 days)";
  if (quarantineDays === 1) return "Delete set-aside folders after 1 day";
  return `Delete set-aside folders after ${quarantineDays} days`;
}

export function isAutomaticCleanupSetting(key: string): boolean {
  return /^root\.[^.]+\.(auto_quarantine|auto_purge)$/.test(key);
}

export function isRetentionSetting(key: string): boolean {
  return key === "policy.max_retain_days" || /^root\.[^.]+\.(retain_days|kind)$/.test(key)
    || /^kind\.[^.]+\.retain_days$/.test(key);
}

export async function loadManagedSettings(): Promise<{ snapshot?: ManagedSettingsSnapshot; error?: string }> {
  try {
    const reply = await query("ManagedSettings");
    if (!("ManagedSettings" in reply)) throw new Error("Quickthorn did not return the managed settings.");
    return { snapshot: reply.ManagedSettings };
  } catch (error) {
    return { error: managedSettingsError(error) };
  }
}

export async function editManagedSettings(edit: ManagedConfigEdit, dryRun: boolean) {
  const reply = await dispatch({ EditManagedSettings: { edit, dry_run: dryRun } });
  if (!reply || !("ManagedSettingsChange" in reply) || reply.ManagedSettingsChange.dryRun !== dryRun) {
    throw new Error("Quickthorn did not confirm the settings change. Reload the settings to check the saved value.");
  }
  return reply.ManagedSettingsChange;
}

export async function setManagedSchedule(enabled: boolean): Promise<ManagedScheduleState> {
  const reply = await dispatch({ SetManagedSchedule: { enabled } });
  if (!reply || !("ManagedSchedule" in reply)) {
    throw new Error("Quickthorn did not confirm the daily check change. Reload the settings to check its status.");
  }
  return reply.ManagedSchedule;
}

export function managedSettingsError(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function locationName(path: string): string {
  return (path.split(/[\\/]/).filter(Boolean).at(-1) ?? "Location")
    .replace(/[^a-zA-Z0-9_-]+/g, "-").slice(0, 64);
}

export function managedValueContext(value: ManagedSettingValue, snapshot: ManagedSettingsSnapshot): string | undefined {
  const [scope, id] = value.key.split(".");
  if (scope === "kind") return snapshot.kinds?.find(kind => kind.id === id)?.label ?? id;
  if (scope === "local") return "This machine";
  if (scope === "root" || scope === "paths") return id;
  return undefined;
}

const TOOL_LABELS: Record<string, string> = {
  cargo: "Cargo",
  go: "Go",
  gradle: "Gradle",
  jest: "Jest",
  npm: "npm",
  pip: "pip",
  playwright: "Playwright",
  pnpm: "pnpm",
  sccache: "sccache",
  uv: "uv",
  vitest: "Vitest",
};

export function toolLabel(id: string): string {
  return TOOL_LABELS[id] ?? id;
}

export function toolSettingId(id: string): string {
  return `profiles.${id}`;
}

export function managedSettingsSearch(snapshot?: ManagedSettingsSnapshot): SettingsSearchEntry[] {
  const entries: SettingsSearchEntry[] = [{
    id: ADD_MANAGED_LOCATION, section: "managed", label: "Monitor a folder",
    description: "Choose a folder and how much space to keep free on its drive.",
    keywords: [ADD_MANAGED_LOCATION, "folder", "setup", "location", "managed", "developer storage", "drive"],
  },{
    id:"storage.tools",section:"managed",label:"Developer tools",description:"Choose which installed tools to monitor and where new files go.",keywords:["tools","cache","developer folder","redirect","temporary files"],
  },{
    id:"storage.cleanup",section:"managed",label:"Automatic cleanup",description:"Review scheduled checks and permanent removal when space is low.",keywords:["cleanup","disk","schedule","space"],
  }];
  if (!snapshot) return entries;
  const descriptions = new Map(snapshot.descriptions.map(item => [item.id, item]));
  for (const entry of entries) {
    const shared = descriptions.get(entry.id);
    if (!shared) continue;
    entry.label = shared.label;
    entry.description = shared.description;
    entry.keywords = [entry.id, ...shared.synonyms];
  }
  const scheduleDesc = descriptions.get(SCHEDULE_DAILY_SETTING);
  if (scheduleDesc && snapshot.schedule?.installed) {
    entries.push({
      id: SCHEDULE_DAILY_SETTING,
      section: "managed",
      label: scheduleDesc.label,
      description: scheduleDesc.description,
      keywords: [SCHEDULE_DAILY_SETTING, ...scheduleDesc.synonyms],
    });
  }
  for (const value of snapshot.values) {
    const description = descriptions.get(value.descriptionId);
    if (!description || value.source.kind==="default") continue;
    const context = managedValueContext(value, snapshot);
    entries.push({
      id: value.key, section: "managed", label: context ? `${description.label} (${context})` : description.label,
      description: description.description, keywords: [value.key, description.id, ...description.synonyms],
    });

  }
  for (const tool of snapshot.tools) {
    entries.push({ id: toolSettingId(tool.id), section: "managed", label: toolLabel(tool.id),
      description: tool.description, keywords: [toolSettingId(tool.id), "tools", "enable", "profile"] });
  }
  return entries;
}
