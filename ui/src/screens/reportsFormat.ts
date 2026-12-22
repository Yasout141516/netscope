import type { Exclusion } from '../ipc/bindings';

/** Shown for the `PrintDialog` outcome. */
export const FALLBACK_TEXT = "Couldn't save the PDF directly \u2014 use Print \u2192 Save as PDF";

const LEFT_OUT: Record<Exclusion, [one: string, many: string]> = {
  YourSide: ['caused on your side is left out', 'caused on your side are left out'],
  DnsOnly: ['DNS-only incident is left out (resolver not known)', 'DNS-only incidents are left out (resolver not known)'],
  NothingMeasured: ['with nothing measured past your router is left out', 'with nothing measured past your router are left out'],
  Ongoing: ['still going on is left out', 'still going on are left out'],
  NoVerdict: ['with no diagnosis is left out', 'with no diagnosis are left out'],
  RouterUnmeasured: ['with the router not measured is left out', 'with the router not measured are left out'],
};

/** "4 incidents caused on your side are left out"; one line per reason. */
export function leftOutLine(reason: Exclusion, n: number): string {
  const [one, many] = LEFT_OUT[reason];
  const text = n === 1 ? one : many;
  // DnsOnly's wording already carries the noun.
  if (reason === 'DnsOnly') return `${n} ${text}`;
  return `${n} ${n === 1 ? 'incident' : 'incidents'} ${text}`;
}

export const incidentCount = (n: number) => (n === 1 ? '1 incident' : `${n} incidents`);
export const deviceCount = (n: number) => (n === 1 ? '1 device' : `${n} devices`);
