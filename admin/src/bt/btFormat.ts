const UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB', 'PiB'];

export const GIB = 1024 ** 3;
export const KIB = 1024;

export function formatBytes(value: number): string {
  let size = Math.max(0, value);
  let unit = 0;
  while (size >= 1024 && unit < UNITS.length - 1) {
    size /= 1024;
    unit += 1;
  }
  return `${size.toFixed(unit === 0 ? 0 : 1)} ${UNITS[unit] ?? 'B'}`;
}

export function formatRate(bytesPerSecond: number): string {
  return `${formatBytes(bytesPerSecond)}/s`;
}

export function formatPercent(fraction: number): string {
  return `${String(Math.floor(Math.min(1, Math.max(0, fraction)) * 1000) / 10)}%`;
}

/** Text for a number input holding `bytes / unit`; empty for `null`. */
export function toUnitText(bytes: number | null, unit: number): string {
  if (bytes === null) return '';
  return String(Math.round((bytes / unit) * 100) / 100);
}

/**
 * Parses a number input holding a multiple of `unit`. Empty means `null` (no limit);
 * `undefined` means the text is not a valid non-negative number.
 */
export function parseUnitText(text: string, unit: number, { allowZero = true } = {}): number | null | undefined {
  const trimmed = text.trim();
  if (trimmed === '') return null;
  if (!/^\d+(\.\d+)?$/u.test(trimmed)) return undefined;
  const bytes = Math.round(Number(trimmed) * unit);
  if (!Number.isSafeInteger(bytes) || (!allowZero && bytes === 0)) return undefined;
  return bytes;
}

/** Parses a whole-number count; empty means `null`. */
export function parseCountText(text: string): number | null | undefined {
  const trimmed = text.trim();
  if (trimmed === '') return null;
  if (!/^\d+$/u.test(trimmed)) return undefined;
  const value = Number(trimmed);
  return value <= 1000 ? value : undefined;
}
