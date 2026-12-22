import type { IncidentRow, LayerRow, Range } from '../ipc/client';
import type { Layer, LayerState, SampleKind } from '../ipc/bindings';

export const RANGES: { value: Range; label: string; ms: number }[] = [
  { value: 'H1', label: '1 h', ms: 3_600_000 },
  { value: 'H24', label: '24 h', ms: 86_400_000 },
  { value: 'D7', label: '7 d', ms: 7 * 86_400_000 },
];

export const LAYER_NAMES: Record<Layer, string> = {
  Pc: 'This PC',
  Wifi: 'Wi-Fi',
  Router: 'Router',
  Dns: 'DNS',
  Isp: 'ISP',
  Internet: 'Internet',
};

/** The table layer an incident's worst sample kind belongs to. */
const KIND_LAYER: Partial<Record<SampleKind, Layer>> = {
  Router: 'Router',
  Isp: 'Isp',
  Internet: 'Internet',
  Dns: 'Dns',
  WifiRssi: 'Wifi',
};

const KIND_CODE: Record<SampleKind, string> = {
  Router: 'router',
  Isp: 'isp',
  Internet: 'internet',
  Dns: 'dns',
  WifiRssi: 'wifi',
  Throughput: 'throughput',
};

export const layerOf = (kind: SampleKind): Layer | undefined => KIND_LAYER[kind];
export const kindName = (kind: SampleKind): string => {
  const l = KIND_LAYER[kind];
  return l ? LAYER_NAMES[l] : 'Throughput';
};

const hhmm = (ms: number) =>
  new Date(ms).toLocaleTimeString('en-GB', { hour: '2-digit', minute: '2-digit', hour12: false });

const WEEKDAYS = ['sun', 'mon', 'tue', 'wed', 'thu', 'fri', 'sat'];

export function clock(ms: number): string {
  return hhmm(ms);
}

const capitalised = (s: string) => s.charAt(0).toUpperCase() + s.slice(1);

/**
 * "14:21", "yest 21:31", "mon 19:05" or "3 Dec 08:10", relative to `now`. With `long`:
 * "Today 14:21", "Yesterday 21:31", "Mon 19:05", and the same date form.
 */
export function when(ms: number, now: number, { long = false } = {}): string {
  const d = new Date(ms);
  const start = (t: number) => new Date(new Date(t).setHours(0, 0, 0, 0)).getTime();
  const days = Math.round((start(now) - start(ms)) / 86_400_000);
  const t = hhmm(ms);
  if (days <= 0) return long ? `Today ${t}` : t;
  if (days === 1) return `${long ? 'Yesterday' : 'yest'} ${t}`;
  if (days < 7) return `${long ? capitalised(WEEKDAYS[d.getDay()]) : WEEKDAYS[d.getDay()]} ${t}`;
  return `${d.getDate()} ${d.toLocaleString('en-GB', { month: 'short' })} ${t}`;
}

/** "1 outage", "2 outages"; `many` defaults to `one` plus "s". */
export const plural = (n: number, one: string, many = `${one}s`): string => `${n} ${n === 1 ? one : many}`;

/** "just now", "5 min ago", "3 h ago" or "2 d ago". */
export function ago(ms: number, now: number): string {
  const min = Math.max(0, Math.floor((now - ms) / 60_000));
  if (min < 1) return 'just now';
  if (min < 60) return `${min} min ago`;
  if (min < 1440) return `${Math.floor(min / 60)} h ago`;
  return `${Math.floor(min / 1440)} d ago`;
}

/** "6 Dec". */
export function dayMonth(ms: number): string {
  const d = new Date(ms);
  return `${d.getDate()} ${d.toLocaleString('en-GB', { month: 'short' })}`;
}

export function duration(startMs: number, endMs: number | null): string {
  if (endMs == null) return 'ongoing';
  const min = Math.round((endMs - startMs) / 60_000);
  if (min < 1) return '<1 min';
  if (min < 60) return `${min} min`;
  const h = Math.floor(min / 60);
  return min % 60 ? `${h} h ${min % 60} min` : `${h} h`;
}

export function formatValue(v: number | null, unit: LayerRow['unit']): string {
  if (v == null) return '—';
  return unit === 'Dbm' ? `${Math.round(v)} dBm`.replace('-', '−') : `${Math.round(v)} ms`;
}

export function formatLoss(v: number | null): string {
  return v == null ? '—' : `${Math.round(v * 10) / 10}%`;
}

export function incidentCode(i: IncidentRow): string {
  return `${KIND_CODE[i.worst]}.${i.peak_loss_pct ? 'loss' : 'slow'}`;
}

export function incidentDetail(i: IncidentRow): string {
  const parts: string[] = [];
  if (i.peak_loss_pct) parts.push(`${Math.round(i.peak_loss_pct * 10) / 10}% loss`);
  if (i.peak_rtt_ms) parts.push(`${Math.round(i.peak_rtt_ms)} ms peak`);
  return parts.join(', ') || 'trouble recorded';
}

export type Headline = { tone: 'ok' | 'warn' | 'bad' | 'dim'; text: string };

/** The one-line summary above the table. */
export function headline(layers: LayerRow[], open: IncidentRow | null): Headline {
  const bad = (s: LayerState | null | undefined) => s === 'Slow' || s === 'Down';
  const word = (s: LayerState) => (s === 'Down' ? 'down' : 'slow');
  // Without a recent reading there is nothing current to summarise.
  if (layers.some((l) => l.state === null)) {
    return { tone: 'dim', text: 'No recent reading. This updates when the monitor reports again.' };
  }
  if (open) {
    const layer = layerOf(open.worst);
    const state = layers.find((l) => l.layer === layer)?.state ?? 'Slow';
    const s = bad(state) ? state : 'Slow';
    return { tone: s === 'Down' ? 'bad' : 'warn', text: `${kindName(open.worst)} is ${word(s)} since ${clock(open.start_ms)}.` };
  }
  // A slow ISP hop on its own is usually the hop deprioritising pings, not the
  // ISP: it only leads the line when the internet is bad too (eng review §5.3).
  const internetBad = bad(layers.find((l) => l.layer === 'Internet')?.state);
  const first = layers.find((l) => bad(l.state) && (l.layer !== 'Isp' || internetBad));
  if (first?.state) {
    return { tone: first.state === 'Down' ? 'bad' : 'warn', text: `${LAYER_NAMES[first.layer]} is ${word(first.state)} now.` };
  }
  return { tone: 'ok', text: 'All layers healthy now.' };
}
