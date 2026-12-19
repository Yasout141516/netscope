import { act, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { vi } from 'vitest';
import { App } from '../App';
import { wifiFixture } from './fixtures';
import { emitEvent, invoke, listening, mockInvoke } from './tauriMock';

const calls = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).length;
const inspector = () => screen.getByRole('complementary', { name: 'Inspector' });
const heading = (band: string) => screen.findByText(`Networks per channel · ${band}`);
const none = { link: null, quality: null, scan: null, networks: [], bands: [] };

/** One minute after the fixture's 14:32 scan, so opening the screen does not scan. */
function freshClock() {
  vi.useFakeTimers({ toFake: ['Date'] });
  vi.setSystemTime(new Date(2026, 11, 14, 14, 33, 0));
}
afterEach(() => vi.useRealTimers());

async function open() {
  freshClock();
  render(<App initialPath="/wifi" />);
  await heading('5 GHz');
}
const useBand = (name: '2.4 GHz' | '5 GHz') =>
  userEvent.click(within(screen.getByRole('group', { name: 'Band' })).getByRole('button', { name }));

test('shows signal, channel and speed for the connected band', async () => {
  await open();
  const strip = screen.getByRole('region', { name: 'Your connection' });
  expect(strip).toHaveTextContent('\u221248 dBm');
  expect(strip).toHaveTextContent('● Excellent');
  expect(strip).toHaveTextContent('149 5 GHz');
  expect(strip).toHaveTextContent('No nearby network overlaps it');
  expect(strip).toHaveTextContent('866 Mbps');
  expect(screen.getByText('● Connected to HomeNet on this PC')).toBeInTheDocument();
  expect(screen.getByText(/18 networks nearby, last scan 14:32/)).toBeInTheDocument();
  expect(calls('scan_wifi')).toBe(0);
});

test('your channel is the one this PC is on, not the strongest of your access points', async () => {
  const link = { ssid: 'HomeNet', bssid: '50:C7:BF:2A:91:4E', rssi_dbm: -60, link_mbps: 866, channel: 157, band: 'Ghz5' as const };
  mockInvoke('get_wifi', () => wifiFixture({ link }));
  await open();
  const strip = screen.getByRole('region', { name: 'Your connection' });
  expect(strip).toHaveTextContent('157 5 GHz');
  await useBand('2.4 GHz');
  expect(strip).toHaveTextContent('6 2.4 GHz');
});

test('band switch changes the chart and the advice', async () => {
  await open();
  expect(screen.getByText('Your 5 GHz network is on a quiet channel.')).toBeInTheDocument();
  await useBand('2.4 GHz');
  await heading('2.4 GHz');
  expect(screen.getByText('Move your 2.4 GHz network from channel 6 (9 nearby networks) to channel 11 (2 nearby networks).')).toBeInTheDocument();
  expect(screen.getByText('● Change suggested')).toBeInTheDocument();
});

test('chart bars are labelled for screen readers', async () => {
  await open();
  await useBand('2.4 GHz');
  const bar = await screen.findByLabelText('Channel 6: 9 networks, 1 yours');
  expect(bar).toHaveAttribute('tabindex', '0');
  act(() => bar.focus());
  const tip = await screen.findByRole('tooltip');
  expect(within(tip).getByText('ch 6 · 9 networks')).toBeInTheDocument();
  expect(within(tip).getByText('you 1')).toBeInTheDocument();
  expect(within(tip).getByText('neighbours 8')).toBeInTheDocument();
});

test('rescan calls scan_wifi and R does the same outside inputs', async () => {
  await open();
  await userEvent.click(screen.getByRole('button', { name: /^Rescan/ }));
  await vi.waitFor(() => expect(calls('scan_wifi')).toBe(1));
  await userEvent.keyboard('r');
  await vi.waitFor(() => expect(calls('scan_wifi')).toBe(2));
});

test('rescan reads Scanning… and is disabled while it runs', async () => {
  let release: (v: unknown) => void = () => {};
  mockInvoke('scan_wifi', () => new Promise((r) => (release = r)));
  await open();
  await userEvent.click(screen.getByRole('button', { name: /^Rescan/ }));
  expect(await screen.findByRole('button', { name: /^Scanning…/ })).toBeDisabled();
  await act(async () => release(wifiFixture()));
  expect(await screen.findByRole('button', { name: /^Rescan/ })).toBeEnabled();
});

test('opening with a stale scan scans once', async () => {
  vi.useFakeTimers({ toFake: ['Date'] });
  vi.setSystemTime(new Date(2026, 11, 14, 14, 37, 0));
  render(<App initialPath="/wifi" />);
  await vi.waitFor(() => expect(calls('scan_wifi')).toBe(1));
  await heading('5 GHz');
  expect(calls('scan_wifi')).toBe(1);
});

test('opening with no scan yet scans once and says so meanwhile', async () => {
  mockInvoke('get_wifi', () => wifiFixture(none));
  mockInvoke('scan_wifi', () => new Promise(() => {}));
  freshClock();
  render(<App initialPath="/wifi" />);
  expect(await screen.findByText('No scan yet.')).toBeInTheDocument();
  expect(screen.getByText('Scan for nearby networks to get a channel suggestion.')).toBeInTheDocument();
  expect(screen.getByText('● No data')).toBeInTheDocument();
  expect(screen.getByRole('button', { name: /^Copy router steps/ })).toBeDisabled();
  expect(screen.getByText(/Not scanned yet/)).toBeInTheDocument();
  await vi.waitFor(() => expect(calls('scan_wifi')).toBe(1));
});

test('location off shows the gate with last-scan time and opens settings', async () => {
  mockInvoke('get_wifi', () => wifiFixture({ location: 'Off' }));
  freshClock();
  render(<App initialPath="/wifi" />);
  expect(await screen.findByText('Location is off')).toBeInTheDocument();
  expect(screen.getByText(/Windows 11 needs Location on to scan for networks\. Showing results from the last scan at 14:32\./)).toBeInTheDocument();
  expect(screen.getByRole('button', { name: /^Rescan/ })).toBeDisabled();
  expect(screen.getByText('Location: Off')).toBeInTheDocument();
  expect(calls('scan_wifi')).toBe(0);
  await userEvent.click(screen.getByRole('button', { name: 'Open Windows settings' }));
  await vi.waitFor(() => expect(calls('open_location_settings')).toBe(1));
});

test('a failed Open Windows settings says where to go instead', async () => {
  const fallback = "Couldn't open Windows settings. Open Settings \u203A Privacy & security \u203A Location yourself.";
  mockInvoke('get_wifi', () => wifiFixture({ location: 'Off' }));
  mockInvoke('open_location_settings', () => Promise.reject(fallback));
  freshClock();
  render(<App initialPath="/wifi" />);
  await userEvent.click(await screen.findByRole('button', { name: 'Open Windows settings' }));
  const message = await screen.findByText(fallback);
  expect(message).toHaveAttribute('role', 'alert');
  expect(message.closest('[class~="gate"]')).not.toBeNull();
});

test('location off with no scan asks for Location instead of a scan', async () => {
  mockInvoke('get_wifi', () => wifiFixture({ ...none, location: 'Off' }));
  freshClock();
  render(<App initialPath="/wifi" />);
  expect(await screen.findByText('Turn on Location to get a channel suggestion.')).toBeInTheDocument();
  expect(screen.queryByText(/Showing results from the last scan/)).not.toBeInTheDocument();
});

test('gate_recovers_when_the_window_regains_focus', async () => {
  let location: 'On' | 'Off' = 'Off';
  mockInvoke('get_wifi', () => wifiFixture({ location }));
  freshClock();
  render(<App initialPath="/wifi" />);
  expect(await screen.findByText('Location is off')).toBeInTheDocument();
  location = 'On';
  act(() => {
    window.dispatchEvent(new Event('focus'));
  });
  await vi.waitFor(() => expect(screen.queryByText('Location is off')).not.toBeInTheDocument());
  await vi.waitFor(() => expect(calls('scan_wifi')).toBe(1));
  await heading('5 GHz');
  expect(calls('scan_wifi')).toBe(1);
});

test('I turned it on while still off explains what to switch', async () => {
  mockInvoke('get_wifi', () => wifiFixture({ location: 'Off' }));
  freshClock();
  render(<App initialPath="/wifi" />);
  await userEvent.click(await screen.findByRole('button', { name: 'I turned it on' }));
  expect(
    await screen.findByText('Location still looks off. Turn on "Let desktop apps access your location" in Windows settings, then come back.'),
  ).toBeInTheDocument();
});

test('no adapter and service stopped show their own copy', async () => {
  mockInvoke('get_wifi', () => wifiFixture({ ...none, unavailable: 'NoAdapter' }));
  freshClock();
  const first = render(<App initialPath="/wifi" />);
  expect(await screen.findByText('No Wi-Fi adapter')).toBeInTheDocument();
  expect(screen.getByText('This PC has no Wi-Fi adapter, so there is nothing to show here.')).toBeInTheDocument();
  expect(screen.queryByRole('table')).not.toBeInTheDocument();
  first.unmount();
  mockInvoke('get_wifi', () => wifiFixture({ ...none, unavailable: 'ServiceStopped' }));
  render(<App initialPath="/wifi" />);
  expect(await screen.findByText('Wi-Fi service is off')).toBeInTheDocument();
  expect(screen.getByText(/WLAN AutoConfig service isn.t running\. Turn Wi-Fi on in Windows settings, or start that service\./)).toBeInTheDocument();
  expect(calls('scan_wifi')).toBe(0);
});

test('wired PC explains that Wi-Fi is not in use', async () => {
  mockInvoke('get_wifi', () => wifiFixture({ link: null, quality: null, unavailable: 'NotConnected', wired: true }));
  freshClock();
  render(<App initialPath="/wifi" />);
  expect(await screen.findByText("This PC is on a wired connection, so Wi-Fi isn't in use. Nearby networks still show when the Wi-Fi adapter is on.")).toBeInTheDocument();
  expect(screen.getByText(/^● Not connected to Wi-Fi/)).toBeInTheDocument();
  expect(screen.getByRole('table', { name: 'Nearby Wi-Fi networks' })).toBeInTheDocument();
  expect(screen.queryByText('Wi-Fi is off or not connected to a network.')).not.toBeInTheDocument();
});

test('not connected and not wired says Wi-Fi is off or not connected', async () => {
  mockInvoke('get_wifi', () => wifiFixture({ link: null, quality: null, unavailable: 'NotConnected', wired: false }));
  freshClock();
  render(<App initialPath="/wifi" />);
  expect(await screen.findByText('Wi-Fi is off or not connected to a network.')).toBeInTheDocument();
  expect(screen.queryByText(/wired connection/)).not.toBeInTheDocument();
});

test('table shows 5 strongest and can show all', async () => {
  await open();
  const table = screen.getByRole('table', { name: 'Nearby Wi-Fi networks' });
  expect(within(table).getAllByRole('row')).toHaveLength(6);
  expect(screen.getByText(/5 strongest of 18/)).toBeInTheDocument();
  await userEvent.click(screen.getByRole('button', { name: 'Show all 18' }));
  expect(within(table).getAllByRole('row')).toHaveLength(19);
  await userEvent.click(screen.getByRole('button', { name: 'Show fewer' }));
  expect(within(table).getAllByRole('row')).toHaveLength(6);
});

test('hidden network and your network are named', async () => {
  await open();
  const table = screen.getByRole('table', { name: 'Nearby Wi-Fi networks' });
  expect(within(table).getByText('(hidden network)')).toBeInTheDocument();
  expect(within(table).getByText('HomeNet (you)')).toBeInTheDocument();
  const row = within(table).getByText('HomeNet (you)').closest('tr')!;
  expect(row).toHaveTextContent('6 / 149');
  expect(row).toHaveTextContent('2.4 + 5 GHz');
  expect(row).toHaveTextContent('WPA2');
});

test('arrow keys move the selection', async () => {
  await open();
  await userEvent.click(screen.getByRole('button', { name: 'HomeNet (you)' }));
  await userEvent.keyboard('{ArrowDown}');
  expect(within(inspector()).getByRole('heading', { name: 'Flat-3B' })).toBeInTheDocument();
  await userEvent.keyboard('{ArrowUp}');
  expect(within(inspector()).getByRole('heading', { name: 'HomeNet (you)' })).toBeInTheDocument();
});

test('inspector shows details and copies the BSSID', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
  await open();
  const side = within(inspector());
  expect(side.getByText('● Connected')).toBeInTheDocument();
  expect(inspector()).toHaveTextContent('50:C7:BF:2A:91:4D');
  expect(inspector()).toHaveTextContent('20 / 80 MHz');
  expect(inspector()).toHaveTextContent('● Weak signal at 08:10: \u221279 dBm for 15 min.');
  await userEvent.click(side.getByRole('button', { name: 'Copy BSSID' }));
  expect(writeText).toHaveBeenCalledWith('50:C7:BF:2A:91:4D');
  await userEvent.click(screen.getByRole('button', { name: 'Flat-3B' }));
  expect(within(inspector()).getByText('● Strong neighbour')).toBeInTheDocument();
  expect(inspector()).not.toHaveTextContent('Weak signal at');
  expect(screen.getByText('Scanning uses the Windows Wi-Fi API and needs Location turned on.')).toBeInTheDocument();
});

test('events list shows mono lines', async () => {
  await open();
  expect(screen.getByText('14:32:00 scan.complete 18 networks 2.1 s')).toBeInTheDocument();
  expect(screen.getByText('08:10:44 wifi.weak \u221279 dBm 15 min')).toBeInTheDocument();
});

test('copy router steps is disabled without steps and copies them with C', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
  await open();
  expect(screen.getByRole('button', { name: /^Copy router steps/ })).toBeDisabled();
  await useBand('2.4 GHz');
  const how = "In your router's settings, open the wireless settings, set the 2.4 GHz channel to 11 and save. Devices reconnect in a few seconds.";
  expect(screen.getByRole('button', { name: /^Copy router steps/ })).toBeEnabled();
  await userEvent.keyboard('c');
  expect(writeText).toHaveBeenCalledWith(how);
});

test('network-changed refetches the Wi-Fi view', async () => {
  await open();
  await listening('network-changed');
  const before = calls('get_wifi');
  emitEvent('network-changed', { network_id: 'zz', label: 'Cafe', profile: 'Unknown', vpn: false, identity_fallback: false });
  await vi.waitFor(() => expect(calls('get_wifi')).toBeGreaterThan(before));
});

const strip = () => screen.getByRole('region', { name: 'Your connection' });

test('strip says "Not connected", not "Needs Location", when Wi-Fi is not connected', async () => {
  mockInvoke('get_wifi', () => wifiFixture({ link: null, quality: null, unavailable: 'NotConnected', location: 'Off' }));
  freshClock();
  render(<App initialPath="/wifi" />);
  await screen.findByText('Wi-Fi is off or not connected to a network.');
  expect(strip()).toHaveTextContent('Not connected');
  expect(strip()).not.toHaveTextContent('Needs Location');
});

test('strip says "Needs Location" when Location hides the values', async () => {
  const link = { ssid: null, bssid: null, rssi_dbm: -60, link_mbps: null, channel: 149, band: 'Ghz5' as const };
  mockInvoke('get_wifi', () => wifiFixture({ link, location: 'Off' }));
  freshClock();
  render(<App initialPath="/wifi" />);
  await heading('5 GHz');
  expect(strip()).toHaveTextContent('Needs Location');
});

test('strip says "Not available" when Location is on and the speed is unknown', async () => {
  const link = { ssid: 'HomeNet', bssid: null, rssi_dbm: -60, link_mbps: null, channel: 149, band: 'Ghz5' as const };
  mockInvoke('get_wifi', () => wifiFixture({ link }));
  await open();
  expect(strip()).toHaveTextContent('Not available');
  expect(strip()).not.toHaveTextContent('Needs Location');
});

test('an unknown band still shows the channel, with no band guessed', async () => {
  const link = { ssid: null, bssid: null, rssi_dbm: -67, link_mbps: null, channel: 161, band: null };
  mockInvoke('get_wifi', () => wifiFixture({ link, bands: [], networks: [], scan: null, location: 'Off' }));
  freshClock();
  render(<App initialPath="/wifi" />);
  await screen.findByText(/Not scanned yet/);
  expect(strip()).toHaveTextContent(/161\s*Band not known/);
  expect(strip()).not.toHaveTextContent('161 2.4 GHz');
  expect(strip()).not.toHaveTextContent('161 5 GHz');
});
