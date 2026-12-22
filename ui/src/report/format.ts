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

/** "12 Dec 08:00–10:00", or "12 Dec 23:30 – 13 Dec 00:45" when the end is on another local day (as Rust `when_span`). */
export function reportSpan(startMs: number, endMs: number, tzOffsetMin: number): string {
  const start = `${reportDay(startMs, tzOffsetMin)} ${reportClock(startMs, tzOffsetMin)}`;
  const dayIndex = (ms: number) => Math.floor((ms + tzOffsetMin * 60_000) / 86_400_000);
  if (dayIndex(startMs) === dayIndex(endMs)) {
    return `${start}\u2013${reportClock(endMs, tzOffsetMin)}`;
  }
  return `${start} \u2013 ${reportDay(endMs, tzOffsetMin)} ${reportClock(endMs, tzOffsetMin)}`;
}

/** Whole minutes, rounded up, as `report::minutes_between` counts them. */
export function lengthWords(startMs: number, endMs: number): string {
  const min = Math.ceil(Math.max(0, endMs - startMs) / 60_000);
  return min === 0 ? 'under 1 min' : `${min} min`;
}

export const latencyWords = (ms: number | null | undefined): string => (ms == null ? 'no data' : `${Math.round(ms)} ms`);
