import { vi } from 'vitest';
import { act, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { App } from '../App';
import { Sparkline } from '../components/Sparkline';
import { overviewFixture, statusFixture } from './fixtures';
import { callArgs, calls, emitEvent, invoke, listening, mockInvoke } from './tauriMock';

test('renders six layers with text status', async () => {
  mockInvoke('get_overview', overviewFixture());
  render(<App initialPath="/" />);
  expect(await screen.findAllByRole('row')).toHaveLength(7); // header + 6
  expect(screen.getAllByText('Healthy').length).toBeGreaterThan(0);
  expect(screen.getByText('All layers healthy now.')).toBeInTheDocument();
  expect(screen.getByText(/isp\.loss/)).toBeInTheDocument();
});

test('unknown network shows the profile banner and Home calls set_network_profile', async () => {
  mockInvoke('get_overview', overviewFixture({ profile: 'Unknown' }));
  render(<App initialPath="/" />);
  await userEvent.click(await screen.findByRole('button', { name: 'Home' }));
  expect(invoke).toHaveBeenCalledWith('set_network_profile', { networkId: 'a1b2', profile: 'Home' });
});

test('a network without a readable router id cannot be set to Home', async () => {
  mockInvoke('get_overview', overviewFixture({ profile: 'Unknown' }));
  mockInvoke(
    'get_status',
    statusFixture({
      network: { network_id: 'a1b2', label: 'Network 9f3c', profile: 'Unknown', vpn: false, identity_fallback: true },
    }),
  );
  render(<App initialPath="/" />);
  expect(await screen.findByText(/can’t identify this network’s router/)).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Home' })).not.toBeInTheDocument();
  expect(screen.queryByText('Is this your network?')).not.toBeInTheDocument();
});

test('a known profile hides the banner', async () => {
  render(<App initialPath="/" />);
  await screen.findAllByRole('row');
  expect(screen.queryByText('Is this your network?')).not.toBeInTheDocument();
});

test('store failure shows the red banner', async () => {
  render(<App initialPath="/" />);
  await listening('store-health');
  emitEvent('store-health', { Failing: { reason: 'disk full', buffered: 3 } });
  expect(await screen.findByText(/History isn’t being saved — disk full/)).toBeInTheDocument();
});

test('vpn banner shows while a VPN is on', async () => {
  render(<App initialPath="/" />);
  await listening('network-changed');
  emitEvent('network-changed', { network_id: 'a1b2', label: 'HomeNet', profile: 'Home', vpn: true, identity_fallback: false });
  expect(await screen.findByText(/A VPN is on/)).toBeInTheDocument();
});

test('range toggle refetches with the new range', async () => {
  render(<App initialPath="/" />);
  await userEvent.click(await screen.findByRole('button', { name: '7 d' }));
  expect(invoke).toHaveBeenCalledWith('get_overview', { range: 'D7' });
  expect(await screen.findByText('Last 7 d')).toBeInTheDocument();
});

test('a tick refetches the overview', async () => {
  render(<App initialPath="/" />);
  await screen.findAllByRole('row');
  const before = invoke.mock.calls.filter((c) => c[0] === 'get_overview').length;
  await listening('monitor-tick');
  emitEvent('monitor-tick', { network_id: 'a1b2', ts_ms: 1, states: {}, values: { Router: 4 } });
  await vi.waitFor(() => expect(invoke.mock.calls.filter((c) => c[0] === 'get_overview').length).toBe(before + 1));
});

test('before the first reading the screen waits calmly instead of failing', async () => {
  mockInvoke('get_overview', new Error('No network yet'));
  mockInvoke('get_status', { monitor: 'Running', store: 'Ok', network: null });
  render(<App initialPath="/" />);
  expect(await screen.findByText('Waiting for the first reading…')).toBeInTheDocument();
  expect(screen.queryByRole('alert')).not.toBeInTheDocument();
});

test('an open incident names the layer and when it started', async () => {
  const o = overviewFixture();
  o.layers[4] = { ...o.layers[4], state: 'Slow' };
  o.open_incident = { id: 9, start_ms: Date.now() - 5 * 60_000, end_ms: null, worst: 'Isp', peak_loss_pct: 5, peak_rtt_ms: 120, notes: null, culprit: null, confidence: null };
  mockInvoke('get_overview', o);
  render(<App initialPath="/" />);
  expect(await screen.findByText(/^ISP is slow since \d\d:\d\d\.$/)).toBeInTheDocument();
  const inspector = screen.getByRole('complementary', { name: /ISP/ });
  expect(within(inspector).getByText('5%')).toBeInTheDocument();
});

test('status bar shows live values from ticks', async () => {
  render(<App initialPath="/" />);
  await listening('monitor-tick');
  emitEvent('monitor-tick', { network_id: 'a1b2', ts_ms: 1, states: {}, values: { Router: 4, Internet: 19, Dns: 12 } });
  expect(await screen.findByText('rtr 4ms')).toBeInTheDocument();
  expect(screen.getByText('net 19ms')).toBeInTheDocument();
});

test('sparkline breaks the line at nulls', () => {
  const { container } = render(<Sparkline values={[1, 2, null, 3]} color="var(--s1)" label="router" />);
  expect(container.querySelectorAll('polyline')).toHaveLength(2);
});

test('a real read failure shows an error line, not the waiting message', async () => {
  mockInvoke('get_overview', new Error('database is locked'));
  render(<App initialPath="/" />);
  expect(await screen.findByText(/Couldn’t read history/)).toBeInTheDocument();
  expect(screen.queryByText('Waiting for the first reading…')).not.toBeInTheDocument();
});

test('the profile banner hides after Home is chosen', async () => {
  let profile: 'Unknown' | 'Home' = 'Unknown';
  mockInvoke('get_overview', () => overviewFixture({ profile }));
  mockInvoke('set_network_profile', () => {
    profile = 'Home';
    return null;
  });
  render(<App initialPath="/" />);
  await userEvent.click(await screen.findByRole('button', { name: 'Home' }));
  await vi.waitFor(() => expect(screen.queryByText('Is this your network?')).not.toBeInTheDocument());
});

test('profile buttons are disabled while saving', async () => {
  let release: () => void = () => {};
  mockInvoke('get_overview', overviewFixture({ profile: 'Unknown' }));
  mockInvoke('set_network_profile', () => new Promise((r) => (release = () => r(null))));
  render(<App initialPath="/" />);
  await userEvent.click(await screen.findByRole('button', { name: 'Home' }));
  expect(screen.getByRole('button', { name: 'Home' })).toBeDisabled();
  expect(screen.getByRole('button', { name: 'Not mine' })).toBeDisabled();
  release();
  await vi.waitFor(() => expect(screen.getByRole('button', { name: 'Home' })).toBeEnabled());
});

test('a failed profile save says so and keeps the banner', async () => {
  mockInvoke('get_overview', overviewFixture({ profile: 'Unknown' }));
  mockInvoke('set_network_profile', new Error('disk full'));
  render(<App initialPath="/" />);
  await userEvent.click(await screen.findByRole('button', { name: 'Home' }));
  expect(await screen.findByText(/Couldn’t save that/)).toBeInTheDocument();
  expect(screen.getByText('Is this your network?')).toBeInTheDocument();
});

test('the activity log shows at most ten entries', async () => {
  const mk = (id: number) => ({ id, start_ms: Date.now() - id * 3_600_000, end_ms: Date.now() - id * 3_600_000 + 60_000, worst: 'Dns' as const, peak_loss_pct: 3, peak_rtt_ms: null, notes: null, culprit: null, confidence: null });
  const o = overviewFixture({ recent: Array.from({ length: 10 }, (_, i) => mk(i + 1)) });
  o.open_incident = { ...mk(99), end_ms: null };
  mockInvoke('get_overview', o);
  render(<App initialPath="/" />);
  await screen.findAllByRole('row');
  expect(within(screen.getByRole('region', { name: 'Activity log' })).getAllByText(/dns\.loss/)).toHaveLength(10);
});

test('a stale reading shows "No recent reading", never Down, and a neutral headline', async () => {
  // The monitor has not written for a while (store failing, backoff, just woke).
  const o = overviewFixture();
  o.layers = o.layers.map((l) => ({ ...l, state: null }));
  mockInvoke('get_overview', o);
  render(<App initialPath="/" />);
  expect(await screen.findByText(/^No recent reading\. This updates when the monitor reports again\.$/)).toBeInTheDocument();
  expect(screen.getAllByText('No recent reading')).toHaveLength(6);
  expect(screen.queryByText('Down')).not.toBeInTheDocument();
  expect(screen.queryByText(/is down now/)).not.toBeInTheDocument();
});

test('a slow ISP hop alone does not lead the headline', async () => {
  const o = overviewFixture();
  o.layers[4] = { ...o.layers[4], state: 'Slow' };
  mockInvoke('get_overview', o);
  render(<App initialPath="/" />);
  expect(await screen.findByText('All layers healthy now.')).toBeInTheDocument();
  expect(screen.queryByText(/ISP is slow/)).not.toBeInTheDocument();
  expect(screen.getByText('Slow')).toBeInTheDocument(); // the ISP row itself
});

test('a slow ISP hop leads the headline when the internet is bad too', async () => {
  const o = overviewFixture();
  o.layers[4] = { ...o.layers[4], state: 'Slow' };
  o.layers[5] = { ...o.layers[5], state: 'Slow' };
  mockInvoke('get_overview', o);
  render(<App initialPath="/" />);
  expect(await screen.findByText('ISP is slow now.')).toBeInTheDocument();
});

test('the inspector shows the newest incident by default and calls it the worst layer', async () => {
  render(<App initialPath="/" />);
  const inspector = await screen.findByRole('complementary', { name: /ISP had trouble/ });
  expect(within(inspector).getByText('worst layer')).toBeInTheDocument();
  expect(within(inspector).queryByText('culprit')).not.toBeInTheDocument();
  expect(within(inspector).queryByRole('button', { name: 'Close details' })).not.toBeInTheDocument();
});

test('with no incidents the inspector says so calmly', async () => {
  mockInvoke('get_overview', overviewFixture({ recent: [] }));
  render(<App initialPath="/" />);
  const inspector = await screen.findByRole('complementary', { name: 'Incident details' });
  expect(within(inspector).getByText('No incidents recorded on this network yet.')).toBeInTheDocument();
});

test('a recovered database shows a one-time notice that can be dismissed', async () => {
  mockInvoke('get_status', statusFixture({ recovered_from: 'C:\\Users\\me\\AppData\\Roaming\\NetScope\\netscope.db.corrupt-20261214-090000' }));
  render(<App initialPath="/" />);
  expect(await screen.findByText(/found its history file damaged/)).toBeInTheDocument();
  expect(screen.getByText(/netscope\.db\.corrupt-20261214-090000/)).toBeInTheDocument();
  await userEvent.click(screen.getByRole('button', { name: 'Dismiss' }));
  expect(screen.queryByText(/found its history file damaged/)).not.toBeInTheDocument();
});

test('no recovery notice when nothing was recovered', async () => {
  render(<App initialPath="/" />);
  await screen.findAllByRole('row');
  expect(screen.queryByText(/history file damaged/)).not.toBeInTheDocument();
});

test('ticks while the window is hidden do not refetch; showing it refetches once', async () => {
  render(<App initialPath="/" />);
  await screen.findAllByRole('row');
  await listening('monitor-tick');
  const calls = () => invoke.mock.calls.filter((c) => c[0] === 'get_overview').length;
  const before = calls();
  const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
  try {
    for (let i = 0; i < 3; i++) {
      emitEvent('monitor-tick', { network_id: 'a1b2', ts_ms: i, states: {}, values: { Router: 4 } });
    }
    await new Promise((r) => setTimeout(r, 20));
    expect(calls()).toBe(before);
    visibility.mockReturnValue('visible');
    act(() => {
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await vi.waitFor(() => expect(calls()).toBeGreaterThan(before));
  } finally {
    visibility.mockRestore();
  }
});

test('status bar values clear when the network goes away or the monitor pauses', async () => {
  render(<App initialPath="/" />);
  await listening('monitor-tick');
  emitEvent('monitor-tick', { network_id: 'a1b2', ts_ms: 1, states: {}, values: { Router: 4, Internet: 19, Dns: 12 } });
  expect(await screen.findByText('rtr 4ms')).toBeInTheDocument();
  emitEvent('network-changed', { network_id: null, label: 'No network', profile: 'Unknown', vpn: false });
  expect(await screen.findByText('rtr –')).toBeInTheDocument();
  expect(screen.getByText('net –')).toBeInTheDocument();
  emitEvent('network-changed', { network_id: 'a1b2', label: 'HomeNet', profile: 'Home', vpn: false });
  expect(await screen.findByText('rtr 4ms')).toBeInTheDocument();
  emitEvent('monitor-health', { Paused: { reason: 'restarting' } });
  expect(await screen.findByText('rtr –')).toBeInTheDocument();
});

const HOUR_TICK = { network_id: 'a1b2', ts_ms: 1, states: {}, values: { Router: 4 } };
const rangeCalls = (range: string) => callArgs('get_overview').filter((a) => (a as { range: string }).range === range).length;

test('on a long range ticks refetch the live hour each time, the long history once a minute', async () => {
  render(<App initialPath="/" />);
  await listening('monitor-tick');
  await userEvent.click(await screen.findByRole('button', { name: '24 h' }));
  await vi.waitFor(() => expect(rangeCalls('H24')).toBe(1));
  const live = rangeCalls('H1');
  emitEvent('monitor-tick', HOUR_TICK);
  await vi.waitFor(() => expect(rangeCalls('H1')).toBe(live + 1));
  expect(rangeCalls('H24')).toBe(1);
  const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 60_000);
  try {
    emitEvent('monitor-tick', HOUR_TICK);
    await vi.waitFor(() => expect(rangeCalls('H24')).toBe(2));
  } finally {
    clock.mockRestore();
  }
});

test('an incident refetches a long range at once', async () => {
  render(<App initialPath="/" />);
  await listening('incident');
  await userEvent.click(await screen.findByRole('button', { name: '7 d' }));
  await vi.waitFor(() => expect(rangeCalls('D7')).toBe(1));
  emitEvent('incident', {});
  await vi.waitFor(() => expect(rangeCalls('D7')).toBe(2));
});

test('a long range shows the live state and reading beside its own history', async () => {
  const router = (now: number, p95: number) =>
    overviewFixture({ layers: overviewFixture().layers.map((l) => (l.layer === 'Router' ? { ...l, now, p95 } : l)) });
  mockInvoke('get_overview', (a: Record<string, unknown> | undefined) => (a?.range === 'H1' ? router(77, 11) : router(5, 99)));
  render(<App initialPath="/" />);
  await userEvent.click(await screen.findByRole('button', { name: '24 h' }));
  const row = (await screen.findByRole('rowheader', { name: 'Router' })).closest('tr')!;
  await vi.waitFor(() => expect(row).toHaveTextContent(/99/));
  expect(row).toHaveTextContent(/77/);
});

test.each([
  ['/monitor', 'get_monitor_week'],
  ['/reports', 'get_isp_report'],
])('incidents while the window is hidden do not refetch %s; showing it refetches once', async (path, cmd) => {
  render(<App initialPath={path} />);
  await listening('incident');
  await vi.waitFor(() => expect(calls(cmd)).toBeGreaterThan(0));
  await new Promise((r) => setTimeout(r, 20));
  const before = calls(cmd);
  const visibility = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden');
  try {
    for (let i = 0; i < 3; i++) emitEvent('incident', {});
    await new Promise((r) => setTimeout(r, 20));
    expect(calls(cmd)).toBe(before);
    visibility.mockReturnValue('visible');
    act(() => {
      document.dispatchEvent(new Event('visibilitychange'));
    });
    await vi.waitFor(() => expect(calls(cmd)).toBe(before + 1));
    await new Promise((r) => setTimeout(r, 20));
    expect(calls(cmd)).toBe(before + 1);
  } finally {
    visibility.mockRestore();
  }
});

test('a dismissed recovery notice stays dismissed when the window is rebuilt', async () => {
  const recovered = (path: string) => mockInvoke('get_status', statusFixture({ recovered_from: path }));
  recovered('C:\\n.db.corrupt-1');
  const first = render(<App initialPath="/" />);
  await userEvent.click(await screen.findByRole('button', { name: 'Dismiss' }));
  first.unmount();
  const second = render(<App initialPath="/" />);
  await screen.findAllByText('Healthy');
  expect(screen.queryByText(/history file damaged/)).not.toBeInTheDocument();
  second.unmount();
  recovered('C:\\n.db.corrupt-2'); // damaged again later: a new notice
  render(<App initialPath="/" />);
  expect(await screen.findByText(/history file damaged/)).toBeInTheDocument();
});

test('a long range whose last read failed is tried again on the next tick', async () => {
  render(<App initialPath="/" />);
  await listening('incident');
  await userEvent.click(await screen.findByRole('button', { name: '24 h' }));
  await vi.waitFor(() => expect(rangeCalls('H24')).toBe(1));
  mockInvoke('get_overview', new Error('busy'));
  emitEvent('incident', {});
  await vi.waitFor(() => expect(rangeCalls('H24')).toBeGreaterThan(1));
  await new Promise((r) => setTimeout(r, 50));
  const before = rangeCalls('H24');
  emitEvent('monitor-tick', HOUR_TICK);
  await vi.waitFor(() => expect(rangeCalls('H24')).toBeGreaterThan(before));
});
