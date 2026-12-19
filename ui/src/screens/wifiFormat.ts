import { eventTime } from './devicesFormat';
import type { AdviceStatus, Band, BandView, NeighbourWord, Security, SignalQuality, WifiEvent } from '../ipc/bindings';

export type Tone = '--ok' | '--warn' | '--bad' | '--muted' | '--dim';

export const BAND_LABEL: Record<Band, string> = { Ghz24: '2.4 GHz', Ghz5: '5 GHz', Ghz6: '6 GHz' };

export const SECURITY_LABEL: Record<Security, string> = {
  Open: 'Open',
  Owe: 'Enhanced Open',
  Wep: 'WEP',
  Wpa: 'WPA',
  Wpa2: 'WPA2',
  Wpa3: 'WPA3',
  Wpa2Wpa3: 'WPA2/WPA3',
  Enterprise: 'Enterprise',
};

export const QUALITY: Record<SignalQuality, Tone> = {
  Excellent: '--ok',
  Good: '--ok',
  Fair: '--warn',
  Weak: '--bad',
};

export const WORD: Record<NeighbourWord, { text: string; tone: Tone }> = {
  Connected: { text: 'Connected', tone: '--ok' },
  StrongNeighbour: { text: 'Strong neighbour', tone: '--warn' },
  Neighbour: { text: 'Neighbour', tone: '--muted' },
  WeakNeighbour: { text: 'Weak neighbour', tone: '--muted' },
};

export const ADVICE_WORD: Record<AdviceStatus, { text: string; tone: Tone }> = {
  NoChange: { text: 'No change needed', tone: '--ok' },
  ChangeSuggested: { text: 'Change suggested', tone: '--warn' },
  NoData: { text: 'No data', tone: '--dim' },
};

/** "−48 dBm", with U+2212 as the minus sign. */
export const dbm = (n: number): string => `${n < 0 ? '\u2212' : ''}${Math.abs(n)} dBm`;

export function overlapNote(n: number): string {
  if (n === 0) return 'No nearby network overlaps it';
  return n === 1 ? 'Overlaps with 1 nearby network' : `Overlaps with ${n} nearby networks`;
}

/** "2.4 + 5 GHz" for several bands, "5 GHz" for one. */
export function bandsText(bands: Band[]): string {
  if (bands.length === 1) return BAND_LABEL[bands[0]];
  return `${bands.map((b) => BAND_LABEL[b].replace(' GHz', '')).join(' + ')} GHz`;
}

/** "20 / 80 MHz". */
export const widthText = (widths: number[]): string => `${widths.join(' / ')} MHz`;

export function eventLine(e: WifiEvent): string {
  if (e.kind === 'ScanComplete') {
    return `${eventTime(e.ts_ms)} scan.complete ${e.networks} ${e.networks === 1 ? 'network' : 'networks'} ${(e.duration_ms / 1000).toFixed(1)} s`;
  }
  return `${eventTime(e.start_ms)} wifi.weak ${dbm(e.worst_dbm)} ${e.minutes} min`;
}

/** Y-axis maximum for the channel chart. */
export const chartMax = (largest: number): number => Math.max(10, Math.ceil(largest / 10) * 10);

/** The band tab to open on: the link's band, else the band holding your network, else one with networks, else 2.4 GHz. */
export function defaultBand(link: { band?: Band | null; channel?: number | null } | null, bands: BandView[]): Band {
  if (link?.band && bands.some((b) => b.band === link.band)) return link.band;
  const yours = bands.filter((b) => b.your_channel != null);
  const match = link?.channel != null ? yours.find((b) => b.your_channel === link.channel) : undefined;
  const found = match ?? yours[0] ?? bands.find((b) => b.bars.some((x) => x.yours + x.others > 0));
  return found?.band ?? 'Ghz24';
}
