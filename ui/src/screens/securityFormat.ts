import type { FindingStatus, FindingView } from '../ipc/security';
import type { Severity } from '../ipc/bindings';
import type { Tone } from '../components/StatusLabel';
import { ago, plural } from './overviewFormat';

export const SEVERITY_WORD: Record<Severity, string> = { review: 'Review', info: 'Info', ok: 'OK' };
export const SEVERITY_TONE: Record<Severity, Tone> = { review: 'warn', info: 'dim', ok: 'ok' };
/** Severities in table order, worst first. */
export const SEVERITIES: Severity[] = ['review', 'info', 'ok'];

const STATUS_WORD: Record<FindingStatus, string> = { open: 'Open', known: 'Known', ignored: 'Ignored' };

/** Only Review and Info rows take Known or Ignored; an OK row is never marked. */
export const isMarkable = (f: Pick<FindingView, 'severity'>): boolean => f.severity !== 'ok';

/** `Passed` for an OK row, which is never marked. */
export const statusWord = (f: FindingView): string => (isMarkable(f) ? STATUS_WORD[f.status] : 'Passed');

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

/** The header's check line: what the last check covered and when, or `Checking…` in place of the time while one runs. */
export function checkedLine(devices: number, hasRouter: boolean, checkedMs: number | null, checking: boolean, now: number): string {
  if (checkedMs == null) return checking ? 'Checking…' : 'Not checked yet.';
  const what = `Checked ${plural(devices, 'device')}${hasRouter ? ' and your router' : ''}`;
  return `${what}, ${checking ? 'Checking…' : `${ago(checkedMs, now)}.`}`;
}
