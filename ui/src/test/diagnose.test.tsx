import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { describe, vi } from 'vitest';
import { App } from '../App';
import { LatencyChart } from '../components/LatencyChart';
import { clock } from '../screens/overviewFormat';
import { diagnosisFixture, incidentsFixture } from './fixtures';
import { emitEvent, invoke, listening, mockInvoke } from './tauriMock';

const runButton = () => screen.getByRole('button', { name: /^(Run test now|Testing)/ });

beforeEach(() => {
  mockInvoke('list_incidents', incidentsFixture());
  mockInvoke('run_diagnosis', diagnosisFixture());
  mockInvoke('get_incident_diagnosis', diagnosisFixture());
});

test('right now runs the test and shows the verdict', async () => {
  render(<App initialPath="/diagnose" />);
  expect(await screen.findByText('Run a test to check every layer now.')).toBeInTheDocument();
  await userEvent.click(runButton());
  expect(invoke).toHaveBeenCalledWith('run_diagnosis', undefined);
  expect(await screen.findByText('It was your provider. Your Wi-Fi and router were fine.')).toBeInTheDocument();
  const table = screen.getByRole('table', { name: 'Layers tested, in order from this PC to the internet' });
  expect(within(table).getAllByRole('row')).toHaveLength(7);
  expect(within(table).getByText('Failed')).toBeInTheDocument();
  expect(screen.getByRole('img', { name: /Response time/ })).toBeInTheDocument();
  expect(screen.getByText('hop 3')).toBeInTheDocument();
  expect(screen.getAllByText('timeout').length).toBeGreaterThan(0);
});

test('progress shows on the button while running', async () => {
  let release: (v: unknown) => void = () => {};
  mockInvoke('run_diagnosis', () => new Promise((r) => (release = r)));
  render(<App initialPath="/diagnose" />);
  await listening('diagnose-progress');
  await userEvent.click(runButton());
  emitEvent('diagnose-progress', { done: 3, total: 6, step: 'Router' });
  const btn = await screen.findByRole('button', { name: /Testing… 3 of 6/ });
  expect(btn).toBeDisabled();
  release(diagnosisFixture());
  await vi.waitFor(() => expect(runButton()).toHaveTextContent('Run test now'));
  expect(runButton()).toBeEnabled();
});

test('pressing R runs the test', async () => {
  render(<App initialPath="/diagnose" />);
  await screen.findByText('Run a test to check every layer now.');
  await userEvent.keyboard('r');
  expect(await screen.findByText('It was your provider. Your Wi-Fi and router were fine.')).toBeInTheDocument();
});

test('picking a past incident loads its diagnosis', async () => {
  render(<App initialPath="/diagnose" />);
  const group = await screen.findByRole('group', { name: 'Problem time' });
  const buttons = await vi.waitFor(() => {
    const b = within(group).getAllByRole('button');
    expect(b).toHaveLength(3);
    return b;
  });
  expect(buttons[2]).toHaveTextContent('Right now');
  await userEvent.click(buttons[1]); // newest incident (id 7)
  expect(invoke).toHaveBeenCalledWith('get_incident_diagnosis', { incidentId: 7 });
  expect(await screen.findByText('It was your provider. Your Wi-Fi and router were fine.')).toBeInTheDocument();
  expect(screen.getByText(/12 min · isp/)).toBeInTheDocument();
});

test('?incident= opens that incident', async () => {
  render(<App initialPath="/diagnose?incident=7" />);
  expect(await screen.findByText('It was your provider. Your Wi-Fi and router were fine.')).toBeInTheDocument();
  expect(invoke).toHaveBeenCalledWith('get_incident_diagnosis', { incidentId: 7 });
});

test('low confidence reads "Not sure yet"', async () => {
  const d = diagnosisFixture();
  d.verdict = { ...d.verdict, confidence: 'Low', badge: '● Not sure', headline: 'Not sure yet — here’s what we saw.' };
  mockInvoke('get_incident_diagnosis', d);
  render(<App initialPath="/diagnose?incident=7" />);
  expect(await screen.findByText('Not sure yet — here’s what we saw.')).toBeInTheDocument();
  expect(screen.getByText('● Not sure')).toBeInTheDocument();
});

test('hop-only loss shows the normal-hop evidence as Passed', async () => {
  const d = diagnosisFixture();
  d.verdict = {
    ...d.verdict,
    culprit: 'None',
    badge: '● No culprit',
    layers: d.verdict.layers.map((l) =>
      l.layer === 'Isp'
        ? { ...l, judgement: 'Slow' as const, hop_normal: true, evidence: 'The provider’s hop is slow to answer pings (normal).' }
        : { ...l, judgement: 'Good' as const },
    ),
  };
  mockInvoke('get_incident_diagnosis', d);
  render(<App initialPath="/diagnose?incident=7" />);
  const row = (await screen.findByText(/slow to answer pings \(normal\)/)).closest('tr')!;
  expect(within(row).getByText('Passed')).toBeInTheDocument();
  expect(within(row).queryByText('Slow')).not.toBeInTheDocument();
});

test('arrow keys move the layer selection and the inspector follows', async () => {
  render(<App initialPath="/diagnose?incident=7" />);
  await screen.findByText('It was your provider. Your Wi-Fi and router were fine.');
  const inspector = screen.getByRole('complementary', { name: /Inspector · step 5 of 6/ }); // culprit row
  expect(within(inspector).getByText('ping your provider’s hop ×20')).toBeInTheDocument();
  const rows = within(screen.getByRole('table')).getAllByRole('button');
  rows[4].focus();
  await userEvent.keyboard('{ArrowDown}');
  expect(screen.getByRole('complementary', { name: /step 6 of 6/ })).toBeInTheDocument();
  await userEvent.keyboard('{ArrowUp}{ArrowUp}');
  const moved = screen.getByRole('complementary', { name: /step 4 of 6/ });
  expect(within(moved).getByText('resolve 12 names')).toBeInTheDocument();
  expect(rows[3]).toHaveFocus();
});

test('no incidents shows only Right now with the calm line', async () => {
  mockInvoke('list_incidents', []);
  render(<App initialPath="/diagnose" />);
  expect(await screen.findByText('No problems recorded on this network yet. Run a test any time.')).toBeInTheDocument();
  const group = screen.getByRole('group', { name: 'Problem time' });
  expect(within(group).getAllByRole('button')).toHaveLength(1);
});

test('a failed run says so calmly', async () => {
  mockInvoke('run_diagnosis', new Error('Couldn’t run the test. Try again.'));
  render(<App initialPath="/diagnose" />);
  await userEvent.click(runButton());
  expect(await screen.findByText('Couldn’t run the test. Try again.')).toBeInTheDocument();
  expect(screen.queryByRole('alert')).not.toBeInTheDocument();
});

test('chart breaks lines at null and labels timeouts in the tooltip', async () => {
  const first = { label: 'Router', values: [4, 4, 4, 4] };
  const second = { label: 'DNS lookup', values: [12, null, 13, 14] };
  const { container } = render(<LatencyChart first={first} second={second} fromMs={Date.UTC(2026, 11, 14, 9, 0)} bucketMs={30_000} />);
  expect(container.querySelectorAll('polyline')).toHaveLength(3); // 1 + 2 runs
  expect(screen.getByRole('img', { name: /Router and DNS lookup/ })).toBeInTheDocument();
  expect(screen.getByText('0–20 ms')).toBeInTheDocument();
  await userEvent.hover(container.querySelector('[data-bucket="1"]')!);
  expect(screen.getByText('timeout')).toBeInTheDocument();
});

test('overview inspector links a diagnosed incident to Diagnose', async () => {
  const { overviewFixture } = await import('./fixtures');
  const o = overviewFixture();
  o.recent[0] = { ...o.recent[0], culprit: 'Provider', confidence: 'High' };
  mockInvoke('get_overview', o);
  render(<App initialPath="/" />);
  const inspector = await screen.findByRole('complementary', { name: /ISP had trouble/ });
  expect(within(inspector).getByText('culprit')).toBeInTheDocument();
  expect(within(inspector).getByText('Culprit: your provider')).toBeInTheDocument();
  expect(within(inspector).getByText('high')).toBeInTheDocument();
  expect(within(inspector).getByRole('link', { name: 'Open in Diagnose' })).toHaveAttribute('href', '/diagnose?incident=7');
});

function withHops(hops: NonNullable<ReturnType<typeof diagnosisFixture>['trace']>['hops']) {
  const d = diagnosisFixture();
  mockInvoke('get_incident_diagnosis', { ...d, trace: { ts_ms: d.from_ms, hops } });
}

test('a lossy transit hop reads as normal, never Failed', async () => {
  withHops([
    { ttl: 1, addr: '192.168.0.1', rtt_ms: 4, loss_pct: 0, role: 'Router' },
    { ttl: 2, addr: '10.0.0.1', rtt_ms: 90, loss_pct: 12, role: 'Transit' },
    { ttl: 3, addr: '1.1.1.1', rtt_ms: 20, loss_pct: 0, role: 'Internet' },
  ]);
  render(<App initialPath="/diagnose?incident=7" />);
  const route = (await screen.findByText('hop 2')).closest('div')!.parentElement!;
  expect(within(route).getByText('Some replies (normal)')).toBeInTheDocument();
  expect(within(route).getAllByText('Replied')).toHaveLength(2);
  expect(within(route).queryByText('Failed')).not.toBeInTheDocument();
});

test('a silent transit hop is No reply; a silent anchor is Failed', async () => {
  withHops([
    { ttl: 1, addr: '192.168.0.1', rtt_ms: 4, loss_pct: 0, role: 'Router' },
    { ttl: 2, addr: null, rtt_ms: null, loss_pct: 100, role: 'Transit' },
    { ttl: 3, addr: '1.1.1.1', rtt_ms: null, loss_pct: 100, role: 'Internet' },
  ]);
  render(<App initialPath="/diagnose?incident=7" />);
  const route = (await screen.findByText('hop 2')).closest('div')!.parentElement!;
  expect(within(route).getByText('No reply')).toBeInTheDocument();
  expect(within(route).getAllByText('Failed')).toHaveLength(1);
});

test('a network switch clears incidents and the live verdict', async () => {
  render(<App initialPath="/diagnose" />);
  await listening('network-changed');
  await userEvent.click(await screen.findByRole('button', { name: /^Run test now/ }));
  expect(await screen.findByText('It was your provider. Your Wi-Fi and router were fine.')).toBeInTheDocument();
  await screen.findByRole('button', { name: /^Run test now/ });
  const calls = () => invoke.mock.calls.filter((c) => c[0] === 'list_incidents').length;
  const before = calls();
  const net = { network_id: 'zz', label: 'Cafe', profile: 'Unknown', vpn: false, identity_fallback: false };
  emitEvent('network-changed', { ...net, network_id: 'a1b2', label: 'HomeNet', profile: 'Home' });
  expect(screen.getByText('It was your provider. Your Wi-Fi and router were fine.')).toBeInTheDocument(); // same network: kept
  emitEvent('network-changed', net);
  await screen.findByText('Run a test to check every layer now.');
  await vi.waitFor(() => expect(calls()).toBeGreaterThan(before));
});

describe('LatencyChart edges', () => {
  const from = Date.UTC(2026, 11, 14, 9, 0);
  test('no buckets does not crash and shows no time labels', () => {
    const { container } = render(<LatencyChart first={{ label: 'A', values: [] }} second={{ label: 'B', values: [] }} fromMs={from} bucketMs={30_000} />);
    expect(container.querySelectorAll('polyline')).toHaveLength(0);
    expect(container.querySelectorAll('[data-bucket]')).toHaveLength(0);
  });
  test('an all-null series draws nothing and max 0 rounds up to 20', () => {
    const { container } = render(<LatencyChart first={{ label: 'A', values: [0, 0] }} second={{ label: 'B', values: [null, null] }} fromMs={from} bucketMs={30_000} />);
    expect(container.querySelectorAll('polyline')).toHaveLength(1);
    expect(screen.getByText('0–20 ms')).toBeInTheDocument();
  });
  test('a single bucket draws a dot', () => {
    const { container } = render(<LatencyChart first={{ label: 'A', values: [5] }} second={{ label: 'B', values: [7] }} fromMs={from} bucketMs={30_000} />);
    expect(container.querySelectorAll('polyline')).toHaveLength(2);
    expect(container.querySelector('polyline')!.getAttribute('points')!.split(' ')).toHaveLength(2);
  });
});

test('a run that finishes after a network switch is dropped', async () => {
  let release: (v: unknown) => void = () => {};
  mockInvoke('run_diagnosis', () => new Promise((r) => (release = r)));
  render(<App initialPath="/diagnose" />);
  await listening('network-changed');
  await vi.waitFor(() => expect(invoke).toHaveBeenCalledWith('get_status', undefined));
  await screen.findByText('Run a test to check every layer now.');
  await userEvent.click(runButton());
  emitEvent('network-changed', { network_id: 'zz', label: 'Cafe', profile: 'Unknown', vpn: false, identity_fallback: false });
  release(diagnosisFixture());
  await vi.waitFor(() => expect(runButton()).toHaveTextContent('Run test now'));
  expect(screen.getByText('Run a test to check every layer now.')).toBeInTheDocument();
  expect(screen.queryByText('It was your provider. Your Wi-Fi and router were fine.')).not.toBeInTheDocument();
});

test('with no network the test still runs and its verdict is kept', async () => {
  // Wi-Fi off: the monitor reports no network, and the test is what says why.
  const d = diagnosisFixture({ incident: null, trace: null });
  d.verdict = { ...d.verdict, culprit: 'Wifi', headline: 'It\'s your Wi-Fi. The internet itself is fine.' };
  let release: (v: unknown) => void = () => {};
  mockInvoke('run_diagnosis', () => new Promise((r) => (release = r)));
  mockInvoke('list_incidents', new Error('No network yet'));
  render(<App initialPath="/diagnose" />);
  await listening('network-changed');
  const none = { network_id: null, label: 'No network', profile: 'Unknown', vpn: false, identity_fallback: false };
  emitEvent('network-changed', none);
  await userEvent.click(runButton());
  expect(runButton()).toBeDisabled();
  release(d);
  expect(await screen.findByText('It\'s your Wi-Fi. The internet itself is fine.')).toBeInTheDocument();
  expect(screen.getByText('No route was recorded for this time.')).toBeInTheDocument();
});

test('the route says when it was traced, past and right now', async () => {
  const d = diagnosisFixture();
  render(<App initialPath="/diagnose?incident=7" />);
  expect(await screen.findByText(`traced ${clock(d.trace!.ts_ms)}`)).toBeInTheDocument();
  const live = diagnosisFixture({ incident: null, trace: { ...d.trace!, ts_ms: d.trace!.ts_ms + 3_600_000 } });
  mockInvoke('run_diagnosis', live);
  await userEvent.click(within(screen.getByRole('group', { name: 'Problem time' })).getByRole('button', { name: 'Right now' }));
  await userEvent.click(runButton());
  expect(await screen.findByText(`traced ${clock(live.trace!.ts_ms)}`)).toBeInTheDocument();
});

test('the backend\'s exact error strings are recognised', async () => {
  // commands.rs sends straight apostrophes; the screen shows its own typography.
  mockInvoke('run_diagnosis', new Error("Couldn't read history."));
  render(<App initialPath="/diagnose" />);
  await userEvent.click(runButton());
  expect(await screen.findByText('Couldn’t read history.')).toBeInTheDocument();
});

test('a failed re-test shows the error above the previous result, which says so', async () => {
  const live = diagnosisFixture({ incident: null, trace: null });
  mockInvoke('run_diagnosis', live);
  render(<App initialPath="/diagnose" />);
  await userEvent.click(runButton());
  await screen.findByText('It was your provider. Your Wi-Fi and router were fine.');
  expect(screen.getByText('Live check')).toBeInTheDocument();
  mockInvoke('run_diagnosis', new Error('Couldn’t run the test. Try again.'));
  await userEvent.click(runButton());
  const error = await screen.findByText('Couldn’t run the test. Try again.');
  expect(screen.getByText('Previous check')).toBeInTheDocument();
  expect(screen.queryByText('Live check')).not.toBeInTheDocument();
  const headline = screen.getByText('It was your provider. Your Wi-Fi and router were fine.');
  expect(error.compareDocumentPosition(headline) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  // The next good run clears it.
  mockInvoke('run_diagnosis', live);
  await userEvent.click(runButton());
  await vi.waitFor(() => expect(screen.queryByText('Couldn’t run the test. Try again.')).not.toBeInTheDocument());
  expect(screen.getByText('Live check')).toBeInTheDocument();
  expect(screen.queryByText('Previous check')).not.toBeInTheDocument();
});

test('?incident= for an incident outside the three most recent still shows it selected', async () => {
  const base = incidentsFixture()[0];
  mockInvoke('list_incidents', [9, 8, 7, 6].map((id, i) => ({ ...base, id, start_ms: base.start_ms - i * 86_400_000 })));
  render(<App initialPath="/diagnose?incident=6" />);
  await screen.findByText('It was your provider. Your Wi-Fi and router were fine.');
  const group = screen.getByRole('group', { name: 'Problem time' });
  await vi.waitFor(() => expect(within(group).getAllByRole('button')).toHaveLength(5));
  const pressed = within(group).getAllByRole('button').filter((b) => b.getAttribute('aria-pressed') === 'true');
  expect(pressed).toHaveLength(1);
  expect(pressed[0]).not.toHaveTextContent('Right now');
  expect(invoke).toHaveBeenCalledWith('get_incident_diagnosis', { incidentId: 6 });
});
