import type { Culprit, Judgement, Layer, SampleKind, TraceHop_Serialize, Verdict } from '../ipc/bindings';
import type { IncidentRow } from '../ipc/client';
import { clock } from './overviewFormat';

export type Tone = 'ok' | 'warn' | 'bad' | 'dim';

export const RESULT: Record<Judgement, { label: string; tone: Tone }> = {
  Good: { label: 'Passed', tone: 'ok' },
  Slow: { label: 'Slow', tone: 'warn' },
  Bad: { label: 'Failed', tone: 'bad' },
  NoData: { label: 'No data', tone: 'dim' },
  NotUsed: { label: 'Not used', tone: 'dim' },
};

/** What the right-now test does for each layer, and what counts as healthy (the monitor's thresholds). */
export const LAYER_META: Record<Layer, { test: string; healthy: string }> = {
  Pc: { test: 'adapter + gateway check', healthy: 'address set, gateway reachable' },
  Wifi: { test: 'signal + link rate', healthy: 'stronger than −75 dBm' },
  Router: { test: 'ping router ×20', healthy: 'under 30 ms, under 3% loss' },
  Dns: { test: 'resolve 3 names', healthy: 'under 150 ms, no timeouts' },
  Isp: { test: 'ping your provider’s hop ×20', healthy: 'under 80 ms, under 3% loss' },
  Internet: { test: 'ping 1.1.1.1 and 8.8.8.8 ×20', healthy: 'under 150 ms, under 3% loss' },
};

/** Index of the layer row to select first: the culprit's, else the first. */
const CULPRIT_ROW: Record<Culprit, number> = {
  None: 0,
  Pc: 0,
  Wifi: 1,
  Router: 2,
  Dns: 3,
  Provider: 4,
  BeyondProvider: 5,
  BeyondRouter: 4,
};
export const defaultRow = (v: Verdict): number => CULPRIT_ROW[v.culprit];

/** The result a row shows: a provider hop that only looks slow to pings passed. */
export const resultOf = (l: { judgement: Judgement; hop_normal: boolean }) => RESULT[l.hop_normal ? 'Good' : l.judgement];

export const verdictTone = (v: Verdict): Tone => (v.confidence === 'Low' ? 'warn' : v.culprit === 'None' ? 'ok' : 'bad');

const CULPRIT_TEXT: Record<Culprit, string> = {
  None: 'No culprit',
  Pc: 'Culprit: this PC',
  Wifi: 'Culprit: your Wi-Fi',
  Router: 'Culprit: your router',
  Dns: 'Culprit: DNS',
  Provider: 'Culprit: your provider',
  BeyondProvider: 'Culprit: beyond your provider',
  BeyondRouter: 'Culprit: beyond your router',
};

/** The verdict badge a stored incident would show, without its dot; `null` when nothing was named. */
export function culpritText(i: IncidentRow): string | null {
  if (!i.culprit || i.culprit === 'None') return null;
  return i.confidence === 'Low' ? 'Not sure' : CULPRIT_TEXT[i.culprit];
}

const WEEKDAYS = ['Sun', 'Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat'];

/** "Today 08:15", "Yesterday 21:40", "Mon 19:05", or "3 Dec 08:10". */
export function dayLabel(ms: number, now: number): string {
  const d = new Date(ms);
  const start = (t: number) => new Date(new Date(t).setHours(0, 0, 0, 0)).getTime();
  const days = Math.round((start(now) - start(ms)) / 86_400_000);
  const t = clock(ms);
  if (days <= 0) return `Today ${t}`;
  if (days === 1) return `Yesterday ${t}`;
  if (days < 7) return `${WEEKDAYS[d.getDay()]} ${t}`;
  return `${d.getDate()} ${d.toLocaleString('en-GB', { month: 'short' })} ${t}`;
}

export const SERIES_NAMES: Record<SampleKind, string> = {
  Router: 'Router',
  Isp: 'Provider hop',
  Internet: 'Internet',
  Dns: 'DNS lookup',
  WifiRssi: 'Wi-Fi signal',
  Throughput: 'Throughput',
};

const HOP_ROLE: Record<TraceHop_Serialize['role'], string> = {
  Router: 'router',
  Lan: 'your network',
  Provider: 'your provider',
  Transit: 'transit',
  Internet: 'internet',
};

export const hopHost = (h: TraceHop_Serialize): string => `${h.addr ?? 'no address'} · ${HOP_ROLE[h.role]}`;

/** A hop's state in the same words as the layer table. A silent hop is not called failed: many routers ignore probes. */
export function hopState(h: TraceHop_Serialize): { label: string; tone: Tone } {
  if (h.rtt_ms == null) return { label: 'No reply', tone: 'dim' };
  if ((h.loss_pct ?? 0) >= 3) return { label: 'Failed', tone: 'bad' };
  if (h.rtt_ms >= 150) return { label: 'Slow', tone: 'warn' };
  return { label: 'Passed', tone: 'ok' };
}
