import type { Band, IspReport_Serialize, Bss_Serialize, ChannelBar, DeviceList_Serialize, DeviceRow_Serialize, Diagnosis_Serialize, NetworkGroup_Serialize, IncidentRow_Serialize, LayerRow_Serialize, MonitorWeek_Serialize, Overview_Serialize, SecurityView_Serialize, Settings, WifiView_Serialize } from '../ipc/bindings';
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
  return { theme: 'Graphite', density: 'Comfortable', isp_name: '', ...overrides };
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

/** One device row; the mockup's defaults are overridden per device. */
function device(o: Partial<DeviceRow_Serialize> & Pick<DeviceRow_Serialize, 'mac' | 'ip' | 'display_name' | 'kind'>): DeviceRow_Serialize {
  return {
    vendor: null,
    hostname: null,
    name_origin: null,
    user_name: null,
    private_mac: false,
    known: false,
    is_new: false,
    first_seen_ms: FIXTURE_NOW_MS - 3 * 86_400_000,
    last_seen_ms: FIXTURE_NOW_MS - 60_000,
    online: true,
    hidden: false,
    services: [],
    ports: [],
    ports_checked_ms: FIXTURE_NOW_MS - 3_600_000,
    identified_by: 'Its MAC address and open ports.',
    ...o,
  };
}

/** The mockup's five devices on a Home network: router, TV, a named phone, a new unknown device, this PC. */
export function devicesFixture(overrides: Partial<DeviceList_Serialize> = {}): DeviceList_Serialize {
  return {
    network_id: 'a1b2',
    devices: [
      device({
        mac: '28:87:BA:4C:10:A2',
        ip: '192.168.0.1',
        display_name: 'Router',
        kind: 'Router',
        vendor: 'TP-Link',
        known: true,
        ports: [{ port: 53, label: 'DNS' }, { port: 80, label: 'web admin' }, { port: 1900, label: 'UPnP' }],
        identified_by: 'It is your gateway, and its MAC belongs to TP-Link.',
      }),
      device({
        mac: '98:4E:8A:21:7F:D0',
        ip: '192.168.0.156',
        display_name: 'Living room TV',
        kind: 'Tv',
        vendor: 'Samsung',
        hostname: 'living-room-tv',
        name_origin: 'Mdns',
        ports: [{ port: 8001, label: 'TV remote' }],
        identified_by: 'The MAC belongs to Samsung and port 8001 is open.',
      }),
      device({
        mac: '8E:31:FD:58:02:45',
        ip: '192.168.0.118',
        display_name: 'Phone',
        kind: 'Phone',
        user_name: 'Phone',
        private_mac: true,
        first_seen_ms: FIXTURE_NOW_MS - 7 * 3_600_000,
        identified_by: 'It uses a private MAC. You named it.',
      }),
      device({
        mac: '6A:0C:B1:93:5E:F4',
        ip: '192.168.0.173',
        display_name: 'Unknown device',
        kind: 'Unknown',
        private_mac: true,
        is_new: true,
        first_seen_ms: FIXTURE_NOW_MS - 39 * 60_000,
        identified_by: 'Private MAC, no name announced, no open ports.',
      }),
      device({
        mac: '3C:91:80:6E:22:1B',
        ip: '192.168.0.245',
        display_name: 'This PC',
        kind: 'ThisPc',
        vendor: 'Realtek',
        known: true,
        ports: [{ port: 135, label: 'RPC' }],
        identified_by: 'The computer NetScope is running on.',
      }),
    ],
    last_scan: { ts_ms: FIXTURE_NOW_MS - 60_000, kind: 'Manual', sweep_ms: 3300, found: 5, addresses: 253, capped_from: null },
    events: [
      { ts_ms: FIXTURE_NOW_MS - 60_000, kind: 'scan.complete', ip: null, mac: null, detail: '5 devices 3.3 s' },
      { ts_ms: FIXTURE_NOW_MS - 39 * 60_000, kind: 'device.joined', ip: '192.168.0.173', mac: '6A:0C:B1:93:5E:F4', detail: 'private MAC' },
    ],
    online: 5,
    new_count: 1,
    ...overrides,
  };
}

/** 14:32 local on the fixture day; the Wi-Fi scan in `wifiFixture`. */
export const WIFI_SCAN_MS = new Date(2026, 11, 14, 14, 32, 0).getTime();

const bss = (ssid: string | null, bssid: string, channel: number, rssi: number, security: Bss_Serialize['security'] = 'Wpa2', width = 20): Bss_Serialize => {
  const band: Band = channel > 14 ? 'Ghz5' : 'Ghz24';
  return { ssid, bssid, channel, band, center_mhz: band === 'Ghz5' ? 5000 + 5 * channel : 2407 + 5 * channel, width_mhz: width, rssi_dbm: rssi, security, wps: false };
};

const group = (
  name: string | null,
  strongest: Bss_Serialize,
  word: NetworkGroup_Serialize['word'],
  note: string,
  extra: Partial<NetworkGroup_Serialize> = {},
): NetworkGroup_Serialize => ({
  name,
  yours: false,
  strongest,
  channels: [strongest.channel],
  bands: [strongest.band],
  widths: [strongest.width_mhz],
  bss_count: 1,
  word,
  note,
  ...extra,
});

const bars = (counts: [number, number][], mine: number): ChannelBar[] =>
  counts.map(([channel, total]) => {
    const yours = channel === mine ? 1 : 0;
    return { channel, yours, others: total - yours };
  });

/** The mockup's five named networks plus 13 weaker neighbours (18 in all), connected to HomeNet on 5 GHz channel 149. */
export function wifiFixture(overrides: Partial<WifiView_Serialize> = {}): WifiView_Serialize {
  const spread = [1, 6, 11, 36, 40, 44, 149, 157, 161, 3, 8, 13, 48];
  const generated = spread.map((ch, i) =>
    group(`Neighbour-${String(i + 1).padStart(2, '0')}`, bss(`Neighbour-${String(i + 1).padStart(2, '0')}`, `AA:BB:CC:00:00:${(i + 1).toString(16).padStart(2, '0').toUpperCase()}`, ch, -80 - (i % 10)), 'WeakNeighbour', 'Too far away to matter much.'),
  );
  return {
    link: { ssid: 'HomeNet', bssid: '50:C7:BF:2A:91:4D', rssi_dbm: -48, link_mbps: 866, channel: 149, band: 'Ghz5' },
    unavailable: null,
    quality: 'Excellent',
    location: 'On',
    wired: false,
    address: '192.168.0.245/24 via 192.168.0.1',
    scan: { ts_ms: WIFI_SCAN_MS, duration_ms: 2100, networks: 18 },
    networks: [
      group('HomeNet', bss('HomeNet', '50:C7:BF:2A:91:4D', 149, -48, 'Wpa2', 80), 'Connected', 'Your network on a TP-Link router at 192.168.0.1. The 5 GHz band is on a quiet channel.', {
        yours: true,
        channels: [6, 149],
        bands: ['Ghz24', 'Ghz5'],
        widths: [20, 80],
        bss_count: 2,
      }),
      group('Flat-3B', bss('Flat-3B', '9C:A2:F4:11:6B:20', 6, -61), 'StrongNeighbour', 'Shares channel 6 with your 2.4 GHz network and adds interference.'),
      group('Rahman_WiFi', bss('Rahman_WiFi', 'C4:6E:1F:7D:03:A8', 1, -66), 'Neighbour', 'Channel 1 overlaps little with channel 6.'),
      group('Office-5G', bss('Office-5G', 'F0:9F:C2:5B:E4:17', 36, -70, 'Wpa3', 80), 'Neighbour', 'On the lower 5 GHz channels, away from your channel 149.'),
      group(null, bss(null, 'B8:27:EB:5C:0A:73', 6, -78), 'WeakNeighbour', 'The name is not broadcast. It still uses channel 6.'),
      ...generated,
    ],
    bands: [
      {
        band: 'Ghz24',
        bars: bars([[1, 4], [2, 0], [3, 1], [4, 0], [5, 0], [6, 9], [7, 0], [8, 1], [9, 0], [10, 0], [11, 2], [12, 0], [13, 1]], 6),
        your_channel: 6,
        overlaps: 8,
        best_channel: 11,
        advice: {
          status: 'ChangeSuggested',
          text: 'Move your 2.4 GHz network from channel 6 (9 nearby networks) to channel 11 (2 nearby networks).',
          how: "In your router's settings, open the wireless settings, set the 2.4 GHz channel to 11 and save. Devices reconnect in a few seconds.",
          note: null,
        },
      },
      {
        band: 'Ghz5',
        bars: bars([[36, 3], [40, 1], [44, 2], [48, 0], [149, 1], [153, 0], [157, 1], [161, 2]], 149),
        your_channel: 149,
        overlaps: 0,
        best_channel: 153,
        advice: { status: 'NoChange', text: 'Your 5 GHz network is on a quiet channel.', how: null, note: 'This PC is already on 5 GHz, the faster band.' },
      },
    ],
    events: [
      { kind: 'ScanComplete', ts_ms: WIFI_SCAN_MS, networks: 18, duration_ms: 2100 },
      { kind: 'WeakSignal', start_ms: new Date(2026, 11, 14, 8, 10, 44).getTime(), minutes: 15, worst_dbm: -79 },
    ],
    ...overrides,
  };
}

/**
 * A calm week ending at the fixture clock: recording began on the second day, one
 * outage (incident 7, a provider fault) and one older slow period (incident 5),
 * and evenings that run slower than daytime.
 */
export function monitorWeekFixture(overrides: Partial<MonitorWeek_Serialize> = {}): MonitorWeek_Serialize {
  const HOUR = 3_600_000;
  const day = new Date(FIXTURE_NOW_MS);
  day.setHours(0, 0, 0, 0);
  day.setDate(day.getDate() - 6);
  const from_ms = day.getTime();
  const index = (ms: number) => Math.floor((ms - from_ms) / HOUR);
  const nowIndex = index(FIXTURE_NOW_MS);
  const [outage, slow] = incidentsFixture();
  const cells: MonitorWeek_Serialize['cells'] = Array.from({ length: 168 }, (_, i) => ({
    state: i < 24 ? 'NotRecorded' : i > nowIndex ? 'Future' : 'Normal',
    minutes: i < 24 || i > nowIndex ? 0 : 60,
    incident_id: null,
  }));
  cells[index(outage.start_ms)] = { state: 'Outage', minutes: 58, incident_id: outage.id };
  cells[index(slow.start_ms)] = { state: 'Slow', minutes: 60, incident_id: slow.id };
  return {
    network_id: 'a1b2',
    from_ms,
    recording_since_ms: from_ms + 24 * HOUR,
    cells,
    events: [
      {
        incident: outage,
        outage: true,
        culprit: 'Provider',
        confidence: 'High',
        headline: 'It was your provider. Your Wi-Fi and router were fine.',
      },
      { incident: slow, outage: false, culprit: null, confidence: null, headline: null },
    ],
    hours: Array.from({ length: 24 }, (_, hour) => ({
      hour,
      p95_ms: hour >= 19 && hour <= 22 ? 66 : 22,
      minutes: 420,
    })),
    evening_p95_ms: 66,
    daytime_p95_ms: 22,
    ...overrides,
  };
}

/** Two included incidents, 6-13 Dec 2026 at UTC+0, as Rust words them. `left_out` is set so tests can prove it is never printed. */
export function ispReportFixture(overrides: Partial<IspReport_Serialize> = {}): IspReport_Serialize {
  const at = (d: number, h: number, m: number) => Date.UTC(2026, 11, d, h, m);
  return {
    meta: {
      network_label: 'HomeNet',
      provider: 'Acme Broadband',
      generated_ms: at(13, 9, 0),
      from_ms: at(6, 0, 0),
      to_ms: at(13, 0, 0),
      period: 'Days7',
      tz_offset_min: 0,
      recorded_hours: 160,
      evening_p95_ms: 61,
      daytime_p95_ms: 24,
    },
    title: 'Internet service complaint for Acme Broadband: 6 Dec 00:00 to 13 Dec 00:00',
    outages: { count: 1, minutes: 12 },
    slow: { count: 1, minutes: 9 },
    incidents: [
      {
        id: 1,
        start_ms: at(12, 21, 31),
        end_ms: at(12, 21, 43),
        when: '12 Dec 21:31 \u2013 21:43',
        length: '12 min',
        outage: true,
        measured: 'Internet: 12% loss, 142 ms peak. Your router: 4 ms, no loss.',
        cause: 'Inside your provider\u2019s network',
        note: null,
      },
      {
        id: 2,
        start_ms: at(8, 19, 5),
        end_ms: at(8, 19, 14),
        when: '8 Dec 19:05 \u2013 19:14',
        length: '9 min',
        outage: false,
        measured: 'Internet: no loss, 210 ms peak. Your router: 3 ms, no loss.',
        cause: 'Not determined',
        note: 'Ended when the PC went to sleep.',
      },
    ],
    left_out: [{ reason: 'YourSide', count: 4 }],
    summary: 'Between 6 Dec 00:00 and 13 Dec 00:00, the connection had 1 outage (12 minutes) and 1 slow period (9 minutes).',
    how_to_read: 'Each row is one time the internet past your router was measurably bad while the router answered normally.',
    little_data: null,
    plain_text: 'unused',
    ...overrides,
  };
}

/** The inventory is the device list; the report leaves hidden devices out. */
export const inventoryFixture = (overrides: Partial<DeviceList_Serialize> = {}): DeviceList_Serialize => devicesFixture(overrides);

export function securityViewFixture(overrides: Partial<SecurityView_Serialize> = {}): SecurityView_Serialize {
  return {
    checked_ms: FIXTURE_NOW_MS - 5 * 60_000,
    stale: false,
    devices_checked: 12,
    has_router: true,
    wifi_checked: true,
    open_review: 1,
    findings: [
      {
        kind: 'port_telnet',
        target: 'AA:BB:CC:00:00:20',
        severity: 'review',
        status: 'open',
        title: 'Telnet is open on Living room TV',
        place: 'Living room TV',
        what: 'Telnet is an old way to log in to a device that sends everything, including passwords, as plain text.',
        why: 'Anyone on your network could read it.',
        todo: 'Turn Telnet off in the device\u2019s settings if you can.',
        first_seen_ms: FIXTURE_NOW_MS - 86_400_000,
      },
      {
        kind: 'upnp_off',
        target: 'router',
        severity: 'ok',
        status: 'open',
        title: 'UPnP is off',
        place: 'Router',
        what: 'UPnP lets devices open ports on your router by themselves.',
        why: 'With it off, nothing can do that.',
        todo: 'Nothing to do.',
        first_seen_ms: FIXTURE_NOW_MS - 86_400_000,
      },
    ],
    exposure: [
      {
        name: 'Living room TV',
        ip: '192.168.0.20',
        mac: 'AA:BB:CC:00:00:20',
        private_mac: false,
        ports: [{ port: 23, label: 'Telnet' }],
        worst: 'review',
      },
    ],
    ...overrides,
  };
}
