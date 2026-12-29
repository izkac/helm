const BYTES_PER_MIB = 1_048_576;
const SIZE_INPUT_ERROR = "Enter a positive size in MB (for example, 64 or 1.5) that equals a whole number of bytes.";
export const DEFAULT_REMOTE_EDIT_MAX_BYTES = 64 * BYTES_PER_MIB;

/** A whole byte needs at most 20 decimal places in MiB. Keep exact values read from core. */
export function formatMaxBytesMiB(bytes: number): string {
  return (bytes / BYTES_PER_MIB).toFixed(20).replace(/\.?0+$/, "");
}

function fractionalBytes(fraction: string): number {
  if (fraction.length > 20) throw new Error(SIZE_INPUT_ERROR);
  const numerator = BigInt(fraction) * BigInt(BYTES_PER_MIB);
  const scale = 10n ** BigInt(fraction.length);
  if (numerator % scale !== 0n) throw new Error(SIZE_INPUT_ERROR);
  return Number(numerator / scale);
}

export function parseMaxBytesInput(raw: string): number {
  const match = /^(\d*)(?:\.(\d+))?$/.exec(raw.trim());
  if (!match?.[0]) throw new Error(SIZE_INPUT_ERROR);
  const fraction = (match[2] ?? "").replace(/0+$/, "");
  const bytes = Number(match[1]) * BYTES_PER_MIB + fractionalBytes(fraction);
  if (!Number.isSafeInteger(bytes) || bytes <= 0) throw new Error(SIZE_INPUT_ERROR);
  return bytes;
}
