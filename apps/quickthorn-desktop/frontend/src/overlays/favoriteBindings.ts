import type { BindingPreview, CommandBindingDetail, CommandInfo, FavoriteBindingTarget } from "../generated/api";

export function favoriteBindingLabel(target: FavoriteBindingTarget | null | undefined): string {
  if (!target) return "Target unavailable";
  switch (target.kind) {
    case "favorite": return target.name;
    case "missing": return `Missing favorite (${target.id})`;
    case "needs_repair": return `${target.name} (Needs repair: ${target.reason})`;
    case "unavailable": return `Favorites unavailable: ${target.diagnostic}`;
    case "unsupported": return `Unsupported target: ${target.reason}`;
  }
}
export function favoriteBindingId(detail: CommandBindingDetail): string | null {
  return detail.target && "id" in detail.target ? detail.target.id : null;
}
/** Core supplied arguments and target facts, paired with every effective chord. */
export function commandBindingDetails(command: CommandInfo): CommandBindingDetail[] {
  return command.bindings.map(chord => command.binding_details?.find(detail => detail.chord === chord) ?? { chord, args: null });
}
export function favoriteBindings(command: CommandInfo): CommandBindingDetail[] {
  return command.id === "hotlist.go" ? commandBindingDetails(command).filter(detail => detail.args != null) : [];
}
export function bindingDescription(detail: CommandBindingDetail): string {
  return detail.args == null ? detail.chord : `${detail.chord} → ${favoriteBindingLabel(detail.target)}`;
}
export function bindingPreviewWarnings(preview: BindingPreview): string[] {
  const warnings: string[] = [];
  for (const map of preview.compositions) {
    const name = map.composition === "desktop" ? "Desktop" : "Terminal";
    for (const displaced of map.displaced_bindings) warnings.push(`${name}: displaces ${displaced.command}, ${bindingDescription(displaced.binding)}`);
    if (map.shadowing_prefix) warnings.push(`${name}: shadowed by prefix ${map.shadowing_prefix.command}, ${bindingDescription(map.shadowing_prefix.binding)}`);
    if (map.quick_key_overlap) warnings.push(`${name}: overlaps Favorites quick key ${map.quick_key_overlap.slot} for ${map.quick_key_overlap.name} (${map.quick_key_overlap.chord})`);
  }
  for (const warning of preview.host_warnings) warnings.push(`${warning.host}: ${warning.reason} (${warning.documentation})`);
  return warnings;
}
