/** The sole low-level adapter for product Command dispatch. Keep semantic-free. */
import { invoke } from "@tauri-apps/api/core";
import { asCoreError } from "./coreError";
import type { Command, QueryResult } from "./generated/api";

export async function sendCoreCommand(command: Command): Promise<QueryResult | null> {
  try {
    return await invoke<QueryResult | null>("dispatch_command", { command });
  } catch (err) {
    throw asCoreError(err);
  }
}
