import type { DeviceKind } from '../ipc/bindings';
import type { DeviceRow } from '../ipc/devices';
import { clock, when } from './overviewFormat';

/** The sentence commands.rs sends for a network that is not Home. */
export const SCANNING_OFF = "Scanning is off on networks you don't own.";
export const NO_ROUTER_ID = 'NetScope can’t identify this network’s router, so it won’t be treated as your home network.';
export const VPN_PAUSE = 'Scanning is paused while a VPN carries your traffic.';

export const KIND_LABEL: Record<DeviceKind, string> = {
  Router: 'Router',
  ThisPc: 'This PC',
  Computer: 'Computer',
  Phone: 'Phone',
  Tv: 'Smart TV',
  Printer: 'Printer',
  Camera: 'Camera',
  Nas: 'Storage',
  Unknown: 'Unknown',
};

export type DeviceFilter = 'All' | 'New' | 'Named';

/** The Device cell's second line (a new device reads as new, whatever else is known). */
export function subline(d: DeviceRow): { text: string; warn: boolean } {
  if (d.is_new) return { text: `NEW · joined ${clock(d.first_seen_ms)}`, warn: true };
  const origin = d.kind === 'ThisPc' ? 'you' : d.user_name ? 'named by you' : d.kind !== 'Unknown' ? 'guessed' : null;
  return { text: origin ? `${KIND_LABEL[d.kind]} · ${origin}` : KIND_LABEL[d.kind], warn: false };
}

export const brand = (d: DeviceRow): string => d.vendor ?? (d.private_mac ? 'Private MAC' : '–');

export const isNamed = (d: DeviceRow): boolean => !!d.user_name;

export function matches(d: DeviceRow, query: string): boolean {
  const q = query.trim().toLowerCase();
  return [d.display_name, d.ip, d.mac, d.vendor, d.hostname].some((f) => f?.toLowerCase().includes(q));
}

export const firstSeen = (d: DeviceRow, now: number): string =>
  d.kind === 'Router' ? 'known' : d.kind === 'ThisPc' ? 'this device' : when(d.first_seen_ms, now);

export function portsText(d: DeviceRow): string {
  if (d.ports_checked_ms === null) return 'Not checked yet';
  if (!d.ports.length) return d.kind === 'Phone' ? 'None open (normal for a phone)' : 'None open';
  return d.ports.map((p) => `${p.port} ${p.label}`).join('\n');
}

export function eventTime(ms: number): string {
  return new Date(ms).toLocaleTimeString('en-GB', { hour12: false });
}

/** "5 online · 1 new · last scan 3.3 s at 14:32", or "Not scanned yet". */
export function summary(online: number, fresh: number, scan: { sweep_ms: number; ts_ms: number } | null): string {
  if (!scan) return 'Not scanned yet';
  return `${online} online · ${fresh} new · last scan ${(scan.sweep_ms / 1000).toFixed(1)} s at ${clock(scan.ts_ms)}`;
}

export const isTyping = (t: EventTarget | null): boolean =>
  t instanceof HTMLElement && (t.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(t.tagName));
