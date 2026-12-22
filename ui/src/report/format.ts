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

export const latencyWords = (ms: number | null | undefined): string => (ms == null ? 'no data' : `${Math.round(ms)} ms`);
