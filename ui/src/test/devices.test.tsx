import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { vi } from 'vitest';
import { App } from '../App';
import { clock } from '../screens/overviewFormat';
import { devicesFixture, statusFixture } from './fixtures';
import { emitEvent, invoke, listening, mockInvoke } from './tauriMock';

const NEW_MAC = '6A:0C:B1:93:5E:F4';
const network = (o: Partial<NonNullable<ReturnType<typeof statusFixture>['network']>>) =>
  mockInvoke('get_status', statusFixture({ network: { ...statusFixture().network!, ...o } }));
const scanButton = () => screen.getByRole('button', { name: /^(Scan|Identifying)/ });
const inspector = () => screen.getByRole('complementary', { name: 'Inspector' });
const table = () => screen.findByRole('table', { name: 'Devices on this network' });

async function open() {
  render(<App initialPath="/devices" />);
  return table();
}

test('lists devices with brand, private MAC and online status', async () => {
  const t = await open();
  expect(within(t).getAllByRole('row')).toHaveLength(6);
  expect(within(t).getAllByText('Private MAC')).toHaveLength(2);
  expect(within(t).getAllByText('● Online')).toHaveLength(5);
  expect(within(t).getByText('Samsung')).toBeInTheDocument();
  expect(within(t).getByText(/^NEW · joined/)).toBeInTheDocument();
  expect(within(t).getByText('Phone · named by you')).toBeInTheDocument();
  expect(within(t).getByText('This PC · you')).toBeInTheDocument();
  expect(screen.getByText(/5 online · 1 new · last scan 3\.3 s at/)).toBeInTheDocument();
  expect(screen.getByText(/scan\.complete/)).toBeInTheDocument();
});

test('scan shows progress then the result', async () => {
  let release: (v: unknown) => void = () => {};
  mockInvoke('scan_devices', () => new Promise((r) => (release = r)));
  await open();
  await listening('device-scan');
  await userEvent.click(scanButton());
  expect(invoke).toHaveBeenCalledWith('scan_devices', { scope: 'Capped' });
  emitEvent('device-scan', { kind: 'Manual', phase: 'Sweep', done: 64, total: 253 });
  const btn = await screen.findByRole('button', { name: /Scanning… 64 of 253/ });
  expect(btn).toBeDisabled();
  emitEvent('device-scan', { kind: 'Manual', phase: 'Identify', done: 2, total: 5 });
  expect(await screen.findByRole('button', { name: /Identifying… 2 of 5/ })).toBeDisabled();
  release({ found: 5, new_devices: [], baseline: false, sweep_ms: 1, total_ms: 2, addresses: 253, capped_from: null });
  await vi.waitFor(() => expect(scanButton()).toHaveTextContent(/^Scan/));
  expect(scanButton()).toBeEnabled();
  expect(scanButton()).not.toHaveTextContent('Identifying');
});

test('a background sweep’s progress does not change the Scan button while the scan waits', async () => {
  mockInvoke('scan_devices', () => new Promise(() => {}));
  await open();
  await listening('device-scan');
  await userEvent.click(scanButton());
  expect(await screen.findByRole('button', { name: /^Scanning…/ })).toBeDisabled();
  emitEvent('device-scan', { kind: 'Light', phase: 'Sweep', done: 64, total: 253 });
  emitEvent('device-scan', { kind: 'Join', phase: 'Identify', done: 2, total: 5 });
  // Give the events a chance to render before checking they changed nothing.
  await new Promise((r) => setTimeout(r, 50));
  expect(screen.getByRole('button', { name: /^Scanning…/ })).not.toHaveTextContent(/\d+ of \d+|Identifying/);
});

test('S starts a scan unless typing in an input', async () => {
  await open();
  await userEvent.type(screen.getByRole('textbox', { name: 'Filter by name, IP, MAC or brand' }), 's');
  expect(invoke).not.toHaveBeenCalledWith('scan_devices', expect.anything());
  await userEvent.click(document.body);
  await userEvent.keyboard('s');
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith('scan_devices', { scope: 'Capped' }));
});

test('not-home network shows the off state with a Home button', async () => {
  network({ profile: 'NotMine' });
  render(<App initialPath="/devices" />);
  expect(await screen.findByText("Scanning is off on networks you don't own.")).toBeInTheDocument();
  expect(screen.queryByRole('table')).not.toBeInTheDocument();
  await userEvent.click(screen.getByRole('button', { name: 'Mark this network as Home' }));
  expect(invoke).toHaveBeenCalledWith('set_network_profile', { networkId: 'a1b2', profile: 'Home' });
});

test('fallback identity shows the off state without a Home button', async () => {
  network({ profile: 'Unknown', identity_fallback: true });
  render(<App initialPath="/devices" />);
  expect(await screen.findByText(/Scanning is off on networks you don't own\./)).toBeInTheDocument();
  expect(screen.getByText(/can’t identify this network’s router/)).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Mark this network as Home' })).not.toBeInTheDocument();
});

test('a VPN keeps the table but pauses scanning', async () => {
  network({ vpn: true });
  await open();
  expect(screen.getByText('Scanning is paused while a VPN carries your traffic.')).toBeInTheDocument();
  expect(scanButton()).toBeDisabled();
});

test('new device banner reviews the device', async () => {
  const d = devicesFixture();
  await open();
  const when = clock(d.devices[3].first_seen_ms);
  const banner = screen.getByRole('status');
  expect(banner).toHaveTextContent(`New device joined at ${when}: 192.168.0.173, private MAC. Do you recognise it?`);
  await userEvent.click(within(banner).getByRole('button', { name: 'Review' }));
  expect(screen.getByRole('button', { name: 'New' })).toHaveAttribute('aria-pressed', 'true');
  expect(within(inspector()).getByRole('heading', { name: 'Unknown device' })).toBeInTheDocument();
  expect(within(await table()).getAllByRole('row')).toHaveLength(2);
});

test('the banner names a new device by brand, and says private MAC only for one', async () => {
  const d = devicesFixture();
  d.devices[3] = { ...d.devices[3], private_mac: false };
  mockInvoke('list_devices', d);
  await open();
  expect(screen.getByRole('status')).toHaveTextContent('192.168.0.173, unknown brand. Do you recognise it?');
});

test('the banner gives a new device its brand when the MAC has one', async () => {
  const d = devicesFixture();
  d.devices[3] = { ...d.devices[3], private_mac: false, vendor: 'Espressif' };
  mockInvoke('list_devices', d);
  await open();
  expect(screen.getByRole('status')).toHaveTextContent('192.168.0.173, Espressif. Do you recognise it?');
});

test('several new devices read as a count', async () => {
  const d = devicesFixture();
  d.devices[1] = { ...d.devices[1], is_new: true };
  mockInvoke('list_devices', d);
  await open();
  expect(await screen.findByText('2 new devices joined. Do you recognise them?')).toBeInTheDocument();
});

test('rename saves on Enter and clears on empty', async () => {
  await open();
  await userEvent.click(screen.getByRole('button', { name: 'Unknown device' }));
  const input = within(inspector()).getByRole('textbox', { name: 'Your name for it' });
  await userEvent.type(input, 'Phone{Enter}');
  expect(invoke).toHaveBeenCalledWith('rename_device', { mac: NEW_MAC, name: 'Phone' });
  await userEvent.clear(input);
  await userEvent.keyboard('{Enter}');
  expect(invoke).toHaveBeenCalledWith('rename_device', { mac: NEW_MAC, name: null });
});

test('Escape reverts a name that was not saved', async () => {
  await open();
  await userEvent.click(screen.getByRole('button', { name: 'Unknown device' }));
  const input = within(inspector()).getByRole('textbox', { name: 'Your name for it' });
  await userEvent.type(input, 'Oops{Escape}');
  expect(input).toHaveValue('');
  await userEvent.tab();
  expect(invoke).not.toHaveBeenCalledWith('rename_device', expect.anything());
});

test('a refused rename shows the reason', async () => {
  mockInvoke('rename_device', new Error('Names can be up to 64 characters.'));
  await open();
  await userEvent.click(screen.getByRole('button', { name: 'Unknown device' }));
  await userEvent.type(within(inspector()).getByRole('textbox', { name: 'Your name for it' }), 'x{Enter}');
  expect(await screen.findByText('Names can be up to 64 characters.')).toBeInTheDocument();
});

test('mark as known calls set_device_known', async () => {
  await open();
  await userEvent.click(screen.getByRole('button', { name: 'Unknown device' }));
  await userEvent.click(within(inspector()).getByRole('button', { name: /^Mark as known/ }));
  expect(invoke).toHaveBeenCalledWith('set_device_known', { mac: NEW_MAC, known: true });
  await userEvent.click(screen.getByRole('button', { name: 'Router' }));
  expect(within(inspector()).getByRole('button', { name: /^Known/ })).toBeDisabled();
});

test('copy IP and identify again act on the selected device', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
  await open();
  await userEvent.click(within(inspector()).getByRole('button', { name: /^Copy IP/ }));
  expect(writeText).toHaveBeenCalledWith('192.168.0.1');
  await userEvent.click(within(inspector()).getByRole('button', { name: /^Identify again/ }));
  expect(invoke).toHaveBeenCalledWith('identify_device', { mac: '28:87:BA:4C:10:A2' });
});

test('arrow keys move the selection', async () => {
  await open();
  screen.getByRole('button', { name: 'Router' }).focus();
  await userEvent.keyboard('{ArrowDown}');
  expect(within(inspector()).getByRole('heading', { name: 'Living room TV' })).toBeInTheDocument();
});

test('hidden devices appear only when the filter matches', async () => {
  const d = devicesFixture();
  d.devices.push({ ...d.devices[0], mac: '00:11:22:33:44:55', ip: '192.168.0.9', display_name: 'Old laptop', hidden: true, online: false, known: false });
  mockInvoke('list_devices', d);
  const t = await open();
  expect(within(t).queryByText('Old laptop')).not.toBeInTheDocument();
  await userEvent.type(screen.getByRole('textbox', { name: 'Filter by name, IP, MAC or brand' }), 'old');
  expect(within(t).getByText('Old laptop')).toBeInTheDocument();
  expect(within(t).getByText('● Offline')).toBeInTheDocument();
});

test('capped scan offers to scan all addresses', async () => {
  const d = devicesFixture();
  mockInvoke('list_devices', { ...d, last_scan: { ...d.last_scan!, addresses: 1022, capped_from: 65534 } });
  await open();
  expect(screen.getByText('This network has 65,534 addresses. NetScope scanned the 1,022 around this PC.')).toBeInTheDocument();
  await userEvent.click(screen.getByRole('button', { name: 'Scan all 65,534' }));
  expect(invoke).toHaveBeenCalledWith('scan_devices', { scope: 'Full' });
});

test('a refused full scan shows the reason', async () => {
  const d = devicesFixture();
  mockInvoke('list_devices', { ...d, last_scan: { ...d.last_scan!, addresses: 1022, capped_from: 65534 } });
  mockInvoke('scan_devices', new Error('This network is too large to scan.'));
  await open();
  await userEvent.click(screen.getByRole('button', { name: 'Scan all 65,534' }));
  expect(await screen.findByText('This network is too large to scan.')).toBeInTheDocument();
});

test('merge is offered only for private MACs', async () => {
  const d = devicesFixture();
  d.devices[2] = { ...d.devices[2], online: false };
  mockInvoke('list_devices', d);
  await open();
  await userEvent.click(screen.getByRole('button', { name: 'Unknown device' }));
  const select = within(inspector()).getByRole('combobox', { name: 'Same device as…' });
  await userEvent.selectOptions(select, '8E:31:FD:58:02:45');
  await userEvent.click(within(inspector()).getByRole('button', { name: 'Merge' }));
  expect(invoke).toHaveBeenCalledWith('merge_devices', { macA: NEW_MAC, macB: '8E:31:FD:58:02:45' });
  await userEvent.click(screen.getByRole('button', { name: 'Router' }));
  expect(within(inspector()).queryByRole('combobox')).not.toBeInTheDocument();
});

test('the merge picker lists only offline devices, never the router or this PC', async () => {
  const d = devicesFixture();
  // the phone and the router are offline; the TV and this PC are online
  d.devices[0] = { ...d.devices[0], online: false };
  d.devices[2] = { ...d.devices[2], online: false };
  mockInvoke('list_devices', d);
  await open();
  await userEvent.click(screen.getByRole('button', { name: 'Unknown device' }));
  const select = within(inspector()).getByRole('combobox', { name: 'Same device as…' });
  const options = within(select).getAllByRole('option').map((o) => o.textContent);
  expect(options).toEqual(['Pick a device', 'Phone · 192.168.0.118']);
});

test('devices-changed refetches the list', async () => {
  await open();
  await listening('devices-changed');
  const d = devicesFixture();
  d.devices[1] = { ...d.devices[1], display_name: 'Bedroom TV' };
  mockInvoke('list_devices', d);
  emitEvent('devices-changed', { network_id: 'a1b2', new_macs: [] });
  expect(await screen.findByRole('button', { name: 'Bedroom TV' })).toBeInTheDocument();
});

test('a Home network with no devices says so', async () => {
  mockInvoke('list_devices', devicesFixture({ devices: [], last_scan: null, events: [], online: 0, new_count: 0 }));
  render(<App initialPath="/devices" />);
  expect(await screen.findByText('No scan yet. Press Scan to find devices on this network.')).toBeInTheDocument();
  expect(screen.getByText('Not scanned yet')).toBeInTheDocument();
});

test('the filter matches the displayed brand text, including Private MAC', async () => {
  const t = await open();
  await userEvent.type(screen.getByRole('textbox', { name: 'Filter by name, IP, MAC or brand' }), 'private');
  expect(within(t).getAllByRole('row')).toHaveLength(3);
  expect(within(t).getByText('Unknown device')).toBeInTheDocument();
  expect(within(t).queryByText('Router')).not.toBeInTheDocument();
});
