export interface Source { file: string; text: string }
export interface AuditResult { inventory: Record<string, unknown[]>; errors: string[] }
export function readSources(root: string): Source[];
export function audit(root: string): AuditResult;
export function auditSources(sources: readonly Source[]): AuditResult;
export function renderInventory(inventory: AuditResult["inventory"]): string;
export function checkAudit(result: AuditResult, committed: string, expected: string): string[];
