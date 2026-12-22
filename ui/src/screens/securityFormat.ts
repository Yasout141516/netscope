import type { FindingStatus, FindingView } from '../ipc/security';
import type { Severity } from '../ipc/bindings';
import type { Tone } from '../components/StatusLabel';
import { plural } from './overviewFormat';

export const SEVERITY_WORD: Record<Severity, string> = { review: 'Review', info: 'Info', ok: 'OK' };
export const SEVERITY_TONE: Record<Severity, Tone> = { review: 'warn', info: 'dim', ok: 'ok' };
/** Severities in table order, worst first. */
export const SEVERITIES: Severity[] = ['review', 'info', 'ok'];

const STATUS_WORD: Record<FindingStatus, string> = { open: 'Open', known: 'Known', ignored: 'Ignored' };

/** `Passed` for an OK row, which is never marked. */
export const statusWord = (f: FindingView): string => (f.severity === 'ok' ? 'Passed' : STATUS_WORD[f.status]);

export const findingKey = (f: Pick<FindingView, 'kind' | 'target'>): string => `${f.kind}|${f.target}`;

/** Ignored rows go after the rest; the backend's order holds within each part. */
export const ignoredLast = (rows: FindingView[]): FindingView[] => [
  ...rows.filter((f) => f.status !== 'ignored'),
  ...rows.filter((f) => f.status === 'ignored'),
];

export function countBySeverity(rows: FindingView[]): Record<Severity, number> {
  const n: Record<Severity, number> = { review: 0, info: 0, ok: 0 };
  for (const f of rows) n[f.severity] += 1;
  return n;
}

/** "just now", "5 min ago", "3 h ago" or "2 d ago". */
export function ago(ms: number, now: number): string {
  const min = Math.max(0, Math.floor((now - ms) / 60_000));
  if (min < 1) return 'just now';
  if (min < 60) return `${min} min ago`;
  if (min < 1440) return `${Math.floor(min / 60)} h ago`;
  return `${Math.floor(min / 1440)} d ago`;
}

/** The header's check line: what the last check covered and when, or `Checking…` in place of the time while one runs. */
export function checkedLine(devices: number, hasRouter: boolean, checkedMs: number | null, checking: boolean, now: number): string {
  if (checkedMs == null) return checking ? 'Checking…' : 'Not checked yet.';
  const what = `Checked ${plural(devices, 'device')}${hasRouter ? ' and your router' : ''}`;
  return `${what}, ${checking ? 'Checking…' : `${ago(checkedMs, now)}.`}`;
}

/** A port as "23 Telnet", or the bare number when it has no name. */
export const portText = (p: { port: number; label?: string | null }): string => (p.label ? `${p.port} ${p.label}` : `${p.port}`);
