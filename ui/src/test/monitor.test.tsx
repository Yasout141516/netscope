import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { App } from '../App';
import { FIXTURE_NOW_MS, incidentsFixture, monitorWeekFixture } from './fixtures';
import { emitEvent, invoke, listening, mockInvoke } from './tauriMock';

const calls = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).length;
const inspector = () => screen.getByRole('complementary', { name: 'Inspector' });
const HINT = 'Click an hour in the grid or a row in the table to inspect it.';
const rows = () => within(screen.getByRole('table')).getAllByRole('row').slice(1);

async function open() {
  render(<App initialPath="/monitor" />);
  await screen.findByRole('heading', { name: 'Monitor', level: 1 });
  await screen.findByRole('table');
}

test('Monitor shows the status line, grid, events and chart from the fixture', async () => {
  await open();
  expect(screen.getByText(/^1 outage this week · 1 slow period\. Recording since \d+ \w+\.$/)).toBeInTheDocument();
  expect(screen.getAllByRole('button', { name: /, (Normal|Slow|Outage|Not recorded)( \u2014 .*)?$/ })).toHaveLength(Math.floor((FIXTURE_NOW_MS - monitorWeekFixture().from_ms) / 3_600_000) + 1);
  expect(within(screen.getByRole('table')).getAllByRole('columnheader').map((h) => h.textContent)).toEqual([
    'When',
    'Length',
    'Layer',
    'Status',
    'What happened',
  ]);
  expect(rows()).toHaveLength(2);
  expect(rows()[0]).toHaveTextContent('12 min');
  expect(rows()[0]).toHaveTextContent('Culprit: your provider');
  expect(rows()[0]).toHaveTextContent('Outage');
  expect(rows()[0]).toHaveTextContent('It was your provider. Your Wi-Fi and router were fine.');
  expect(rows()[1]).toHaveTextContent('Slow');
  expect(rows()[1]).toHaveTextContent('\u2014');
  expect(rows()[1]).toHaveTextContent('No verdict is available for this incident.');
  expect(screen.getByRole('heading', { name: 'Latency by time of day · p95 over 7 days' })).toBeInTheDocument();
  expect(screen.getByText('slow above 150 ms')).toBeInTheDocument();
  expect(screen.getByText('Evenings (19:00\u201323:00) run about 3.0\u00d7 slower than daytime.')).toBeInTheDocument();
  const log = within(screen.getByRole('region', { name: 'Log' }));
  expect(log.getAllByText(/^(Outage started|Slow period started|Ended after \d+ min)$/)).toHaveLength(4);
  expect(log.queryByText(/ISP|DNS|provider/)).toBeNull();
  expect(inspector()).toHaveTextContent('Click an hour in the grid or a row in the table to inspect it.');
  const args = invoke.mock.calls.find((c) => c[0] === 'get_monitor_week')?.[1] as { fromMs: number; tzOffsetMin: number };
  expect(args.tzOffsetMin).toBe(-new Date().getTimezoneOffset());
  expect(new Date(args.fromMs).getHours()).toBe(0);
});

test('clicking an event selects it and offers Open diagnosis for that incident', async () => {
  await open();
  await userEvent.click(within(rows()[0]).getByRole('button'));
  expect(within(rows()[0]).getByRole('button')).toHaveAttribute('aria-pressed', 'true');
  expect(inspector()).toHaveTextContent('It was your provider. Your Wi-Fi and router were fine.');
  expect(inspector()).toHaveTextContent('Culprit: your provider');
  expect(inspector()).not.toHaveTextContent('12%');
  expect(inspector()).not.toHaveTextContent('142 ms');
  expect(inspector()).not.toHaveTextContent('peak');
  const link = within(inspector()).getByRole('link', { name: 'Open diagnosis' });
  expect(link).toHaveAttribute('href', `/diagnose?incident=${incidentsFixture()[0].id}`);
});

test('clicking an hour shows its state and the minutes recorded', async () => {
  await open();
  await userEvent.click(screen.getAllByRole('button', { name: /, Outage( \u2014 .*)?$/ })[0]);
  expect(inspector()).toHaveTextContent(/^Inspector(Mon|Tue|Wed|Thu|Fri|Sat|Sun)\w* \d\d:00/);
  expect(inspector()).toHaveTextContent('Outage');
  expect(inspector()).toHaveTextContent('58 of 60 minutes recorded');
});

test('O toggles outages only', async () => {
  await open();
  const toggle = screen.getByRole('button', { name: /Outages only/ });
  expect(toggle).toHaveAttribute('aria-pressed', 'false');
  expect(screen.getAllByRole('button', { name: /, Slow$/ })).toHaveLength(1);
  await userEvent.keyboard('o');
  expect(toggle).toHaveAttribute('aria-pressed', 'true');
  expect(rows()).toHaveLength(1);
  expect(rows()[0]).toHaveTextContent('Outage');
  expect(screen.queryByRole('button', { name: /, Slow$/ })).toBeNull();
  await userEvent.keyboard('o');
  expect(toggle).toHaveAttribute('aria-pressed', 'false');
  expect(rows()).toHaveLength(2);
});

test('an incident event refetches the week', async () => {
  await open();
  await listening('incident');
  const before = calls('get_monitor_week');
  emitEvent('incident', { Opened: {} });
  await vi.waitFor(() => expect(calls('get_monitor_week')).toBeGreaterThan(before));
});

test('a Low-confidence verdict says Not sure', async () => {
  const w = monitorWeekFixture();
  w.events[0] = { ...w.events[0], confidence: 'Low' };
  mockInvoke('get_monitor_week', () => w);
  await open();
  expect(rows()[0]).toHaveTextContent('Not sure');
  expect(rows()[0]).not.toHaveTextContent('Culprit');
});

test('a network change clears the selection', async () => {
  await open();
  await userEvent.click(within(rows()[0]).getByRole('button'));
  expect(inspector()).toHaveTextContent('Open diagnosis');
  await listening('network-changed');
  emitEvent('network-changed', { network_id: 'zzzz', label: 'Cafe', profile: 'Unknown', vpn: false, identity_fallback: false });
  await vi.waitFor(() => expect(inspector()).toHaveTextContent(HINT));
});

test('with no network yet it says so', async () => {
  mockInvoke('get_monitor_week', () => new Error('No network yet'));
  render(<App initialPath="/monitor" />);
  expect(await screen.findByText('No network yet. Connect and try again.')).toBeInTheDocument();
  expect(screen.queryByRole('alert')).toBeNull();
});

test('a read error shows as an alert', async () => {
  mockInvoke('get_monitor_week', () => new Error("Couldn't read history."));
  render(<App initialPath="/monitor" />);
  expect(await screen.findByRole('alert')).toHaveTextContent("Couldn't read history.");
});

test('hovering an hour shows day, hour, state and the incident title', async () => {
  await open();
  const cell = screen.getByRole('button', { name: /, Outage \u2014 It was your provider\. Your Wi-Fi and router were fine\.$/ });
  expect(cell).toHaveAttribute('title', expect.stringMatching(/^\w+ \d\d:00 \u00b7 Outage \u00b7 It was your provider\. Your Wi-Fi and router were fine\.$/));
  const slow = screen.getByRole('button', { name: /, Slow$/ });
  expect(slow).toHaveAttribute('title', expect.stringMatching(/^\w+ \d\d:00 \u00b7 Slow$/));
});

test('selecting an event marks its hours in the grid', async () => {
  await open();
  expect(document.querySelector('[aria-current="true"]')).toBeNull();
  await userEvent.click(within(rows()[0]).getByRole('button'));
  const marked = screen.getAllByRole('button', { name: /^\w+ \d\d:00, / }).filter((b) => b.getAttribute('aria-current') === 'true');
  expect(marked.length).toBeGreaterThan(0);
  expect(marked.some((b) => /, Outage/.test(b.getAttribute('aria-label')!))).toBe(true);
  // The slow incident's hour is not part of the outage's span.
  expect(screen.getByRole('button', { name: /, Slow$/ })).not.toHaveAttribute('aria-current');
});

test('a full event list says 100+ rather than a count', async () => {
  const w = monitorWeekFixture();
  w.events = Array.from({ length: 100 }, (_, n) => ({ ...w.events[1], incident: { ...w.events[1].incident, id: 1000 + n } }));
  mockInvoke('get_monitor_week', () => w);
  await open();
  expect(screen.getByText(/^100\+ outages and slow periods this week\./)).toBeInTheDocument();
});
