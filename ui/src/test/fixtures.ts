import type { Diagnosis_Serialize, IncidentRow_Serialize, LayerRow_Serialize, Overview_Serialize, Settings } from '../ipc/bindings';
import type { Status } from '../ipc/client';

/** Fixed clock for fixtures: 2026-12-14 15:00:00 UTC. */
export const FIXTURE_NOW_MS = Date.UTC(2026, 11, 14, 15, 0, 0);

const ramp = (base: number, n = 24): (number | null)[] => Array.from({ length: n }, (_, i) => base + (i % 5));

export function layersFixture(): LayerRow_Serialize[] {
  return [
    { layer: 'Pc', state: 'Ok', now: null, unit: 'Ms', spark: Array(24).fill(null), p95: null, loss_pct: null },
    { layer: 'Wifi', state: 'Ok', now: -48, unit: 'Dbm', spark: ramp(-52), p95: -60, loss_pct: null },
    { layer: 'Router', state: 'Ok', now: 4, unit: 'Ms', spark: ramp(3), p95: 8, loss_pct: 0 },
    {
      layer: 'Dns',
      state: 'Ok',
      now: 12,
      unit: 'Ms',
      spark: [...ramp(11, 20), null, null, 12, 13],
      p95: 21,
      loss_pct: 0,
    },
    {
      layer: 'Isp',
      state: 'Ok',
      now: 19,
      unit: 'Ms',
      spark: [18, 17, 19, 21, 80, 131, 90, 26, ...ramp(16, 16)],
      p95: 96,
      loss_pct: 0.4,
    },
    { layer: 'Internet', state: 'Ok', now: 19, unit: 'Ms', spark: ramp(18), p95: 30, loss_pct: 0 },
  ];
}

/** A healthy network with one closed incident (yesterday, 12 minutes of ISP loss). */
export function overviewFixture(overrides: Partial<Overview_Serialize> = {}): Overview_Serialize {
  const start = FIXTURE_NOW_MS - 18 * 3_600_000;
  return {
    network_id: 'a1b2',
    label: 'HomeNet',
    profile: 'Home',
    layers: layersFixture(),
    open_incident: null,
    recent: [
      {
        id: 7,
        start_ms: start,
        end_ms: start + 12 * 60_000,
        worst: 'Isp',
        peak_loss_pct: 12,
        peak_rtt_ms: 142,
        culprit: null,
        confidence: null,
        notes: null,
      },
    ],
    ...overrides,
  };
}

export function settingsFixture(overrides: Partial<Settings> = {}): Settings {
  return { theme: 'Graphite', density: 'Comfortable', ...overrides };
}

export function statusFixture(overrides: Partial<Status> = {}): Status {
  return {
    monitor: 'Running',
    store: 'Ok',
    network: { network_id: 'a1b2', label: 'HomeNet', profile: 'Home', vpn: false, identity_fallback: false },
    recovered_from: null,
    ...overrides,
  };
}

/** Two incidents, newest first: yesterday's provider fault (diagnosed) and an older undiagnosed one. */
export function incidentsFixture(): IncidentRow_Serialize[] {
  const start = FIXTURE_NOW_MS - 18 * 3_600_000;
  return [
    {
      id: 7,
      start_ms: start,
      end_ms: start + 12 * 60_000,
      worst: 'Isp',
      peak_loss_pct: 12,
      peak_rtt_ms: 142,
      notes: null,
      culprit: 'Provider',
      confidence: 'High',
    },
    {
      id: 5,
      start_ms: start - 30 * 3_600_000,
      end_ms: start - 30 * 3_600_000 + 5 * 60_000,
      worst: 'Dns',
      peak_loss_pct: null,
      peak_rtt_ms: 400,
      notes: null,
      culprit: null,
      confidence: null,
    },
  ];
}

/** A provider-side fault over 12 minutes, with a route trace. */
export function diagnosisFixture(overrides: Partial<Diagnosis_Serialize> = {}): Diagnosis_Serialize {
  const incident = incidentsFixture()[0];
  const from = incident.start_ms;
  const lay = (
    layer: Diagnosis_Serialize['verdict']['layers'][number]['layer'],
    judgement: Diagnosis_Serialize['verdict']['layers'][number]['judgement'],
    measured: string,
    evidence: string,
    hop_normal = false,
  ) => ({ layer, judgement, measured, evidence, hop_normal });
  return {
    verdict: {
      culprit: 'Provider',
      confidence: 'High',
      badge: '● Culprit: your provider',
      headline: 'It was your provider. Your Wi-Fi and router were fine.',
      detail: 'The router answered in 4 ms the whole time. From hop 3, 12% of packets were lost.',
      layers: [
        lay('Pc', 'Good', 'Connected', 'This PC’s network connection is up.'),
        lay('Wifi', 'Good', '-49 dBm', 'Wi-Fi signal looked fine.'),
        lay('Router', 'Good', '4 ms', 'Your router looked fine.'),
        lay('Dns', 'Good', '14 ms', 'Your DNS server looked fine.'),
        lay('Isp', 'Bad', '12% loss', 'The first hop at your provider was failing: 12% loss.'),
        lay('Internet', 'Slow', '142 ms', 'The internet was slow while the provider leg was degraded.'),
      ],
    },
    incident,
    from_ms: from,
    to_ms: from + 12 * 60_000,
    chart: {
      first: 'Router',
      second: 'Internet',
      first_values: Array(24).fill(4),
      second_values: [20, 21, 22, 20, 21, 88, 120, 142, 131, 110, 97, 60, 31, 22, null, null, 20, 19, 19, 18, 19, 19, 18, 19],
      bucket_ms: 30_000,
    },
    trace: {
      ts_ms: from + 60_000,
      hops: [
        { ttl: 1, addr: '192.168.0.1', rtt_ms: 4, loss_pct: 0, role: 'Router' },
        { ttl: 2, addr: '10.20.0.1', rtt_ms: 9, loss_pct: 0, role: 'Provider' },
        { ttl: 3, addr: null, rtt_ms: null, loss_pct: 100, role: 'Transit' },
        { ttl: 4, addr: '1.1.1.1', rtt_ms: 131, loss_pct: 12, role: 'Internet' },
      ],
    },
    ...overrides,
  };
}
