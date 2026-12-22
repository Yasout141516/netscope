import { cleanup, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { vi } from 'vitest';
import { App } from '../App';
import { NO_NETWORK_TEXT } from '../ipc/client';
import { FIXTURE_NOW_MS, securityViewFixture, statusFixture } from './fixtures';
import { callArgs, calls, emitEvent, inspector, invoke, listening, mockInvoke } from './tauriMock';

const rowButton = (title: string) => screen.getByRole('button', { name: title });

const TELNET = 'Telnet is open on Living room TV';
const UPNP = 'UPnP is off';

/** The fixture's check was 5 minutes before FIXTURE_NOW_MS. */
function freshClock() {
  vi.useFakeTimers({ toFake: ['Date'] });
  vi.setSystemTime(FIXTURE_NOW_MS);
}
afterEach(() => vi.useRealTimers());

async function open(view = securityViewFixture()) {
  freshClock();
  mockInvoke('get_security', () => view);
  mockInvoke('get_security_badge', view.open_review);
  render(<App initialPath="/security" />);
  await screen.findByRole('heading', { name: 'Security' });
  await screen.findByRole('button', { name: TELNET });
}

/** A view with one finding of each severity and a known and an ignored one. */
function mixed() {
  const base = securityViewFixture();
  const f = (kind: 'port_smb' | 'unknown_device' | 'wps_off', target: string, severity: 'review' | 'info' | 'ok', status: 'open' | 'known' | 'ignored', title: string) => ({
    ...base.findings[0],
    kind,
    target,
    severity,
    status,
    title,
    place: 'Somewhere',
  });
  return securityViewFixture({
    findings: [
      f('port_smb', 'AA:00', 'review', 'ignored', 'File sharing is open'),
      base.findings[0],
      f('unknown_device', 'AA:01', 'info', 'known', 'Unknown device joined'),
      base.findings[1],
    ],
  });
}

test('Security lists findings with severity and status words', async () => {
  await open();
  const rows = within(screen.getByRole('table', { name: 'Findings' })).getAllByRole('row');
  expect(rows).toHaveLength(3);
  expect(rows[1]).toHaveTextContent('Review');
  expect(rows[1]).toHaveTextContent(TELNET);
  expect(rows[1]).toHaveTextContent('Living room TV');
  expect(rows[1]).toHaveTextContent('Open');
  expect(rows[2]).toHaveTextContent('OK');
  expect(rows[2]).toHaveTextContent('Passed');
  expect(screen.getByText('1 Review')).toBeInTheDocument();
  expect(screen.getByText('0 Info')).toBeInTheDocument();
  expect(screen.getByText('1 OK')).toBeInTheDocument();
  expect(screen.getByText('Checked 12 devices and your router, 5 min ago.')).toBeInTheDocument();
  expect(screen.getByText('NetScope only scans your own network and never tries passwords.')).toBeInTheDocument();
  const exposure = within(screen.getByRole('region', { name: 'Exposure by device' }));
  expect(exposure.getAllByRole('columnheader').map((h) => h.textContent)).toEqual(['Device', 'IP', 'Open ports', 'MAC', 'Result']);
  expect(exposure.getByText('23 Telnet')).toBeInTheDocument();
});

test('a check with no router says so in the header', async () => {
  await open(securityViewFixture({ has_router: false, devices_checked: 3 }));
  expect(screen.getByText('Checked 3 devices, 5 min ago.')).toBeInTheDocument();
  expect(screen.getByText("Couldn't find your router in the scan.")).toBeInTheDocument();
  expect(screen.getByRole('button', { name: /^Open router page/ })).toBeDisabled();
});

test('the filter shows only the chosen severity', async () => {
  await open(mixed());
  const filter = within(screen.getByRole('group', { name: 'Filter by severity' }));
  expect(filter.getByRole('button', { name: 'All 4' })).toHaveAttribute('aria-pressed', 'true');
  await userEvent.click(filter.getByRole('button', { name: 'Info 1' }));
  const table = screen.getByRole('table', { name: 'Findings' });
  expect(within(table).getAllByRole('row')).toHaveLength(2);
  expect(within(table).getByText('Unknown device joined')).toBeInTheDocument();
  await userEvent.click(filter.getByRole('button', { name: 'OK 1' }));
  expect(within(table).getAllByRole('row')).toHaveLength(2);
  expect(within(table).getByText(UPNP)).toBeInTheDocument();
});

test('ignored rows sort last and say Ignored', async () => {
  await open(mixed());
  const rows = within(screen.getByRole('table', { name: 'Findings' })).getAllByRole('row').slice(1);
  expect(rows.map((r) => within(r).getByRole('button').textContent)).toEqual([TELNET, 'Unknown device joined', UPNP, 'File sharing is open']);
  expect(rows[3]).toHaveTextContent('Ignored');
  expect(rows[1]).toHaveTextContent('Known');
});

test('the inspector shows what, why and what to do verbatim', async () => {
  await open();
  const f = securityViewFixture().findings[0];
  const panel = within(inspector());
  expect(panel.getByRole('heading', { name: 'What it is' }).nextElementSibling).toHaveTextContent(f.what);
  expect(panel.getByRole('heading', { name: 'Why it matters' }).nextElementSibling).toHaveTextContent(f.why);
  expect(panel.getByRole('heading', { name: 'What to do' }).nextElementSibling).toHaveTextContent(f.todo);
  await userEvent.click(rowButton(UPNP));
  expect(panel.getByRole('heading', { name: UPNP })).toBeInTheDocument();
  expect(panel.getByText('Nothing to do.')).toBeInTheDocument();
});

test('Mark as known and Ignore call set_finding_status and OK rows cannot be marked', async () => {
  await open();
  const panel = within(inspector());
  await userEvent.click(panel.getByRole('button', { name: /^Mark as known/ }));
  expect(invoke).toHaveBeenCalledWith('set_finding_status', { kind: 'port_telnet', target: 'AA:BB:CC:00:00:20', status: 'known' });
  await userEvent.click(panel.getByRole('button', { name: /^Ignore/ }));
  expect(invoke).toHaveBeenCalledWith('set_finding_status', { kind: 'port_telnet', target: 'AA:BB:CC:00:00:20', status: 'ignored' });
  await userEvent.keyboard('m');
  await vi.waitFor(() => expect(calls('set_finding_status')).toBe(3));
  await userEvent.click(rowButton(UPNP));
  expect(panel.queryByRole('button', { name: /^Mark as known/ })).not.toBeInTheDocument();
  expect(panel.queryByRole('button', { name: /^Ignore/ })).not.toBeInTheDocument();
  await userEvent.keyboard('i');
  expect(calls('set_finding_status')).toBe(3);
});

test('a marked finding shows Known or Ignored and a second press sets it back to open', async () => {
  const view = mixed();
  mockInvoke('set_finding_status', () => view);
  await open(view);
  await userEvent.click(rowButton('Unknown device joined'));
  const panel = within(inspector());
  expect(panel.getByRole('button', { name: /^Known/ })).toHaveAttribute('aria-pressed', 'true');
  await userEvent.click(panel.getByRole('button', { name: /^Known/ }));
  expect(invoke).toHaveBeenCalledWith('set_finding_status', { kind: 'unknown_device', target: 'AA:01', status: 'open' });
  await userEvent.click(rowButton('File sharing is open'));
  await userEvent.click(panel.getByRole('button', { name: /^Ignored/ }));
  expect(invoke).toHaveBeenCalledWith('set_finding_status', { kind: 'port_smb', target: 'AA:00', status: 'open' });
});

test('Open router page calls open_router_page with no arguments', async () => {
  await open();
  await userEvent.click(screen.getByRole('button', { name: /^Open router page/ }));
  await vi.waitFor(() => expect(calls('open_router_page')).toBe(1));
  expect(callArgs('open_router_page')[0]).toBeUndefined();
  await userEvent.keyboard('o');
  await vi.waitFor(() => expect(calls('open_router_page')).toBe(2));
});

test('a stale view runs a check on open, a fresh one does not', async () => {
  await open();
  expect(calls('run_security_check')).toBe(0);
  cleanup();
  vi.useRealTimers();
  const stale = securityViewFixture({ stale: true });
  mockInvoke('get_security', () => stale);
  mockInvoke('run_security_check', () => new Promise((r) => setTimeout(() => r(securityViewFixture({ devices_checked: 7 })), 300)));
  render(<App initialPath="/security" />);
  expect(await screen.findByText(/Checking…/)).toBeInTheDocument();
  expect(await screen.findByText(/Checked 7 devices and your router/)).toBeInTheDocument();
  expect(calls('run_security_check')).toBe(1);
});

test('Re-check runs a check, and R does too', async () => {
  await open();
  await userEvent.click(screen.getAllByRole('button', { name: /^Re-check/ })[0]);
  await vi.waitFor(() => expect(calls('run_security_check')).toBe(1));
  await userEvent.keyboard('r');
  await vi.waitFor(() => expect(calls('run_security_check')).toBe(2));
});

test('not home shows the refusal and no tables', async () => {
  mockInvoke('get_security', new Error('Security checks run on networks you\u2019ve marked as home.'));
  render(<App initialPath="/security" />);
  expect(await screen.findByRole('alert')).toHaveTextContent('Security checks run on networks you\u2019ve marked as home.');
  expect(screen.queryByRole('table')).not.toBeInTheDocument();
  expect(calls('run_security_check')).toBe(0);
});

test('no Wi-Fi facts shows the Wi-Fi line', async () => {
  await open(securityViewFixture({ wifi_checked: false }));
  expect(screen.getByText('Wi-Fi checks need a Wi-Fi scan.')).toBeInTheDocument();
});

test('the sidebar badge shows open Review findings', async () => {
  await open(securityViewFixture({ open_review: 3 }));
  expect(within(screen.getByRole('link', { name: /^Security/ })).getByText('3')).toBeInTheDocument();
});

test('no badge when nothing is open to review', async () => {
  await open(securityViewFixture({ open_review: 0 }));
  expect(screen.getByRole('link', { name: 'Security' })).toBeInTheDocument();
});

test('a network change or a device scan re-reads the view', async () => {
  await open();
  await listening('devices-changed');
  const before = calls('get_security');
  emitEvent('devices-changed', {});
  await vi.waitFor(() => expect(calls('get_security')).toBeGreaterThan(before));
});

test('a device scan does not re-read the badge, or the view while a check runs', async () => {
  await open();
  await listening('devices-changed');
  const badge = calls('get_security_badge');
  expect(badge).toBe(1);
  // The check's own scan reports its devices before the check answers.
  mockInvoke('run_security_check', () => new Promise((r) => setTimeout(() => r(securityViewFixture({ devices_checked: 7 })), 300)));
  await userEvent.keyboard('r');
  await vi.waitFor(() => expect(calls('run_security_check')).toBe(1));
  const views = calls('get_security');
  emitEvent('devices-changed', {});
  expect(await screen.findByText(/^Checked 7 devices/)).toBeInTheDocument();
  expect(calls('get_security')).toBe(views);
  expect(calls('get_security_badge')).toBe(badge);
});

test('with no network yet nothing is read and the screen says so', async () => {
  mockInvoke('get_status', statusFixture({ network: null }));
  render(<App initialPath="/security" />);
  expect(await screen.findByText(NO_NETWORK_TEXT)).toBeInTheDocument();
  expect(calls('get_security')).toBe(0);
  expect(calls('get_security_badge')).toBe(0);
});

const net = (id: string | null) => ({ network_id: id, label: 'HomeNet', profile: 'Home', vpn: false, identity_fallback: false });
const REFUSAL = 'Security checks run on networks you\u2019ve marked as home.';

test('a refusal after data was cached replaces the tables and the badge', async () => {
  await open(securityViewFixture({ open_review: 3 }));
  expect(screen.getByRole('link', { name: /^Security/ })).toHaveTextContent('3');
  await listening('network-changed');
  mockInvoke('get_security', new Error(REFUSAL));
  mockInvoke('get_security_badge', 0);
  emitEvent('network-changed', net('other'));
  expect(await screen.findByRole('alert')).toHaveTextContent(REFUSAL);
  expect(screen.queryByRole('table')).not.toBeInTheDocument();
  expect(screen.getByRole('link', { name: 'Security' })).not.toHaveTextContent('3');
});

test('network-changed re-reads the security view and the badge', async () => {
  await open();
  await listening('network-changed');
  const before = calls('get_security');
  const badge = calls('get_security_badge');
  emitEvent('network-changed', net('b'));
  await vi.waitFor(() => expect(calls('get_security')).toBeGreaterThan(before));
  await vi.waitFor(() => expect(calls('get_security_badge')).toBeGreaterThan(badge));
});

test('after a network change a stale view runs exactly one new check', async () => {
  mockInvoke('run_security_check', () => securityViewFixture({ stale: false }));
  await open(securityViewFixture({ stale: true }));
  await vi.waitFor(() => expect(calls('run_security_check')).toBe(1));
  await listening('network-changed');
  mockInvoke('get_security', () => securityViewFixture({ stale: true }));
  emitEvent('network-changed', net('b'));
  await vi.waitFor(() => expect(calls('run_security_check')).toBe(2));
  await new Promise((r) => setTimeout(r, 100));
  expect(calls('run_security_check')).toBe(2);
});

test('a fresh view after a network change runs no check', async () => {
  await open();
  await listening('network-changed');
  const before = calls('get_security');
  emitEvent('network-changed', net('b'));
  await vi.waitFor(() => expect(calls('get_security')).toBeGreaterThan(before));
  await new Promise((r) => setTimeout(r, 100));
  expect(calls('run_security_check')).toBe(0);
});

test('a refused first load then a Home network with a stale view runs exactly one check', async () => {
  vi.useRealTimers();
  mockInvoke('get_security', new Error(REFUSAL));
  mockInvoke('run_security_check', () => securityViewFixture());
  render(<App initialPath="/security" />);
  expect(await screen.findByRole('alert')).toHaveTextContent(REFUSAL);
  expect(calls('run_security_check')).toBe(0);
  await listening('network-changed');
  mockInvoke('get_security', () => securityViewFixture({ stale: true }));
  emitEvent('network-changed', net('home'));
  await vi.waitFor(() => expect(calls('run_security_check')).toBe(1));
  await new Promise((r) => setTimeout(r, 100));
  expect(calls('run_security_check')).toBe(1);
});

test('pressing I twice on the default selection ignores and then reopens the same finding', async () => {
  const view = mixed();
  let current = view;
  mockInvoke('set_finding_status', (a: Record<string, unknown> | undefined) => {
    const { kind, target, status } = a as { kind: string; target: string; status: 'open' | 'known' | 'ignored' };
    current = { ...current, findings: current.findings.map((f) => (f.kind === kind && f.target === target ? { ...f, status } : f)) };
    return current;
  });
  await open(view);
  // The default selection is the first row, Telnet (the ignored File sharing sorts last).
  await userEvent.keyboard('i');
  await vi.waitFor(() => expect(calls('set_finding_status')).toBe(1));
  await screen.findByRole('button', { name: /^Ignored/ });
  await userEvent.keyboard('i');
  await vi.waitFor(() => expect(calls('set_finding_status')).toBe(2));
  expect(callArgs('set_finding_status')[0]).toEqual({ kind: 'port_telnet', target: 'AA:BB:CC:00:00:20', status: 'ignored' });
  expect(callArgs('set_finding_status')[1]).toEqual({ kind: 'port_telnet', target: 'AA:BB:CC:00:00:20', status: 'open' });
});

test('the header says Checking… with no trailing period', async () => {
  vi.useRealTimers();
  mockInvoke('get_security', () => securityViewFixture({ stale: true }));
  mockInvoke('run_security_check', () => new Promise((r) => setTimeout(() => r(securityViewFixture()), 300)));
  render(<App initialPath="/security" />);
  const line = await screen.findByText(/Checking…/);
  expect(line.textContent).toBe('Checked 12 devices and your router, Checking…');
});

test('with no stored check the header says so instead of a time', async () => {
  freshClock();
  mockInvoke('get_security', () => securityViewFixture({ checked_ms: null, stale: true, findings: [] }));
  mockInvoke('run_security_check', () => new Promise((_, no) => setTimeout(() => no('Turn off your VPN to run a check.'), 300)));
  render(<App initialPath="/security" />);
  // A first check runs at once: nothing was checked yet, so nothing to say it was.
  const line = await screen.findByText('Checking…');
  expect(line.textContent).toBe('Checking…');
  expect(await screen.findByRole('alert')).toHaveTextContent('Turn off your VPN to run a check.');
  expect(screen.getByText('Not checked yet.')).toBeInTheDocument();
  expect(screen.queryByText(/not yet\./)).toBeNull();
});

test.each([
  ['a check', 'run_security_check', 'r'],
  ['a mark', 'set_finding_status', 'm'],
])('%s that answers after a network change does not show under the new network', async (_, cmd, key) => {
  await open();
  await listening('network-changed');
  // The reply for the old network comes back late.
  mockInvoke(cmd, () => new Promise((r) => setTimeout(() => r(securityViewFixture({ devices_checked: 7 })), 300)));
  await userEvent.keyboard(key);
  await vi.waitFor(() => expect(calls(cmd)).toBe(1));
  mockInvoke('get_security', () => securityViewFixture({ devices_checked: 3 }));
  emitEvent('network-changed', net('b'));
  expect(await screen.findByText(/^Checked 3 devices/)).toBeInTheDocument();
  await new Promise((r) => setTimeout(r, 400));
  expect(screen.getByText(/^Checked 3 devices/)).toBeInTheDocument();
  expect(screen.queryByText(/^Checked 7 devices/)).toBeNull();
});

test('the badge has a name with context', async () => {
  await open(securityViewFixture({ open_review: 3 }));
  expect(screen.getByRole('link', { name: 'Security 3 to review' })).toBeInTheDocument();
});

test('a mark and a check both update the sidebar badge', async () => {
  await open(securityViewFixture({ open_review: 3 }));
  mockInvoke('set_finding_status', () => securityViewFixture({ open_review: 2 }));
  await userEvent.click(within(inspector()).getByRole('button', { name: /^Mark as known/ }));
  expect(await screen.findByRole('link', { name: 'Security 2 to review' })).toBeInTheDocument();
  mockInvoke('run_security_check', () => securityViewFixture({ open_review: 0 }));
  await userEvent.keyboard('r');
  await vi.waitFor(() => expect(screen.getByRole('link', { name: 'Security' })).toBeInTheDocument());
});
