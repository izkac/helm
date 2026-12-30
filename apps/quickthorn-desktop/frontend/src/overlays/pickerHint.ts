import type { CommandInfo } from "../generated/api";

/** Null alone means parameter-free; old responses must not guess from chord order. */
export function pickerBindings(command: CommandInfo | undefined): string[] {
  return command?.binding_details?.filter(binding => binding.args === null).map(binding => binding.chord) ?? [];
}
/** The keys that also step the open picker's views. A two-step chord cannot, so it is left out. */
export function pickerViewKeys(commands: readonly CommandInfo[]): string[] {
  return pickerBindings(commands.find(command => command.id === "hotlist.go")).filter(chord => !chord.includes(", "));
}
export function pickerBindingHint(commands: readonly CommandInfo[]): string {
  return pickerBindings(commands.find(command => command.id === "hotlist.go"))[0] ?? "";
}
