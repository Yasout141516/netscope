import type { Culprit, Judgement, Layer, SampleKind, TraceHop_Serialize, Verdict } from '../ipc/bindings';
import type { IncidentRow } from '../ipc/client';
import type { Tone } from '../components/StatusLabel';
import { when } from './overviewFormat';

export type { Tone };

export const RESULT: Record<Judgement, { label: string; tone: Tone }> = {
  Good: { label: 'Passed', tone: 'ok' },
  Slow: { label: 'Slow', tone: 'warn' },
  Bad: { label: 'Failed', tone: 'bad' },
  NoData: { label: 'No data', tone: 'dim' },
  NotUsed: { label: 'Not used', tone: 'dim' },
};

/**
 * What the right-now test does for each layer, and what counts as healthy. The thresholds are client copies of
 * detector.rs's defaults, as `CULPRIT_TEXT` copies copy.rs's badges; diagnoseFormat.test.ts pins them.
 */
export const LAYER_META: Record<Layer, { test: string; healthy: string }> = {
  Pc: { test: 'adapter + gateway check', healthy: 'address set, gateway reachable' },
  Wifi: { test: 'signal + link rate', healthy: 'stronger than −75 dBm' },
  Router: { test: 'ping router ×20', healthy: 'under 30 ms, under 3% loss' },
  Dns: { test: 'resolve 12 names', healthy: 'under 150 ms, under 3% loss' },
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
  BeyondRouter: 5,
};
export const defaultRow = (v: Verdict): number => CULPRIT_ROW[v.culprit];

/** The result a row shows: a provider hop that only looks slow to pings passed. */
export const resultOf = (l: { judgement: Judgement; hop_normal: boolean }) => RESULT[l.hop_normal ? 'Good' : l.judgement];

export const verdictTone = (v: Verdict): Tone => (v.confidence === 'Low' ? 'warn' : v.culprit === 'None' ? 'ok' : 'bad');

export const CULPRIT_TEXT: Record<Culprit, string> = {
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

/** "Today 08:15", "Yesterday 21:40", "Mon 19:05", or "3 Dec 08:10". */
export const dayLabel = (ms: number, now: number): string => when(ms, now, { long: true });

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

/**
 * A hop's state. Loss or silence on a mid-path hop is normal (routers deprioritise probes), so only the
 * anchor (the internet end) can read Failed, and only when it never replied. Everything else is neutral.
 */
export function hopState(h: TraceHop_Serialize): { label: string; tone: Tone } {
  if (h.rtt_ms == null) return h.role === 'Internet' ? { label: 'Failed', tone: 'bad' } : { label: 'No reply', tone: 'dim' };
  if ((h.loss_pct ?? 0) > 0) return { label: 'Some replies (normal)', tone: 'dim' };
  return { label: 'Replied', tone: 'dim' };
}
