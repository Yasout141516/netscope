import type { LayerRow_Serialize, Overview_Serialize, Settings } from '../ipc/bindings';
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
