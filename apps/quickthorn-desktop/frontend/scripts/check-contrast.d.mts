/** Types for the parts of `check-contrast.mjs` that tests import. */
export function modernName(theme: string): string;

export function loadPalettes(tokensCss: string): {
  themes: Record<string, Record<string, string>>;
};

export function checkContrast(
  tokensCss: string,
  baseCss?: string,
): {
  themes: string[];
  results: { themeName: string; label: string; ratio: number; floor: number; pass: boolean }[];
  failures: string[];
};
