import { vi } from 'vitest';
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { App } from '../App';
import { Sparkline } from '../components/Sparkline';
import { overviewFixture } from './fixtures';
import { emitEvent, invoke, listening, mockInvoke } from './tauriMock';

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
  emitEvent('network-changed', { network_id: 'a1b2', label: 'HomeNet', profile: 'Home', vpn: true });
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
  o.open_incident = { id: 9, start_ms: Date.now() - 5 * 60_000, end_ms: null, worst: 'Isp', peak_loss_pct: 5, peak_rtt_ms: 120, notes: null };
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
