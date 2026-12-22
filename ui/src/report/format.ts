const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** A UTC date that reads as local wall-clock time at `tzOffsetMin` (minutes east of UTC). */
const local = (ms: number, tzOffsetMin: number) => new Date(ms + tzOffsetMin * 60_000);
const two = (n: number) => String(n).padStart(2, '0');

/** "12 Dec", in the report's own time zone so it matches the Rust-made wording. */
export function reportDay(ms: number, tzOffsetMin: number): string {
  const d = local(ms, tzOffsetMin);
  return `${d.getUTCDate()} ${MONTHS[d.getUTCMonth()]}`;
}

/** "12 Dec 2026". */
export function reportDate(ms: number, tzOffsetMin: number): string {
  return `${reportDay(ms, tzOffsetMin)} ${local(ms, tzOffsetMin).getUTCFullYear()}`;
}

export function reportClock(ms: number, tzOffsetMin: number): string {
  const d = local(ms, tzOffsetMin);
  return `${two(d.getUTCHours())}:${two(d.getUTCMinutes())}`;
}

/** Whole minutes, rounded up, as `report::minutes_between` counts them. */
export function lengthWords(startMs: number, endMs: number): string {
  const min = Math.ceil(Math.max(0, endMs - startMs) / 60_000);
  return min === 0 ? 'under 1 min' : `${min} min`;
}

export const latencyWords = (ms: number | null | undefined): string => (ms == null ? 'no data' : `${Math.round(ms)} ms`);
