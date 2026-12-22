import type { CellState } from '../ipc/bindings';
import { dayMonth } from './overviewFormat';

type EventLike = { incident: { end_ms?: number | null; notes?: string | null }; outage: boolean };
type WeekLike = { recording_since_ms: number | null; events: EventLike[] };

const CELL_WORD: Record<CellState, string> = {
  Outage: 'Outage',
  Slow: 'Slow',
  Normal: 'Normal',
  NotRecorded: 'Not recorded',
  Future: 'Future',
};

export const cellWord = (state: string): string => CELL_WORD[state as CellState] ?? 'Future';

/** The start of hour cell `index` in a week that begins at local midnight `fromMs`, by local date and hour. */
export function hourStart(fromMs: number, index: number): number {
  const t = new Date(fromMs);
  t.setDate(t.getDate() + Math.floor(index / 24));
  t.setHours(index % 24, 0, 0, 0);
  return t.getTime();
}

/** "Monday". */
export const weekdayName = (ms: number): string => new Date(ms).toLocaleString('en-GB', { weekday: 'long' });

/** "Monday 21:00". */
export const hourLabel = (weekday: string, hour: number): string => `${weekday} ${String(hour).padStart(2, '0')}:00`;

const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/** Rust returns at most this many events (`MAX_EVENTS` in history_read.rs). */
export const EVENTS_CAP = 100;

export function statusLine(week: WeekLike): string {
  const outages = week.events.filter((e) => e.outage).length;
  const slow = week.events.length - outages;
  const head =
    week.events.length >= EVENTS_CAP
      ? `${EVENTS_CAP}+ outages and slow periods this week.`
      : outages + slow === 0
      ? 'No outages or slow periods this week.'
      : `${[
          outages ? `${plural(outages, 'outage', 'outages')} this week` : null,
          slow ? `${plural(slow, 'slow period', 'slow periods')}${outages ? '' : ' this week'}` : null,
        ]
          .filter(Boolean)
          .join(' · ')}.`;
  return week.recording_since_ms == null ? head : `${head} Recording since ${dayMonth(week.recording_since_ms)}.`;
}

/** Shown only when evenings are clearly worse: 1.5× and at least 20 ms more. */
export function eveningTakeaway(evening: number | null, daytime: number | null): string | null {
  if (evening == null || daytime == null || daytime <= 0) return null;
  if (evening < 1.5 * daytime || evening < daytime + 20) return null;
  return `Evenings (19:00\u201323:00) run about ${(evening / daytime).toFixed(1)}\u00d7 slower than daytime.`;
}

export function eventStatus(e: EventLike): 'Ongoing' | 'Outage' | 'Slow' {
  if (e.incident.end_ms == null) return 'Ongoing';
  return e.outage ? 'Outage' : 'Slow';
}

/** By close note; a Map, so a note never matches an inherited key. */
const CUT_SHORT = new Map([
  ['asleep', 'Ended when the PC went to sleep.'],
  ['network changed', 'Ended when the PC changed networks.'],
  ['monitor stopped', 'Ended when NetScope stopped.'],
]);

export const cutShortText = (notes: string | null | undefined): string | null => CUT_SHORT.get(notes ?? '') ?? null;
