import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { App } from '../App';
import { FIXTURE_NOW_MS, incidentsFixture, monitorWeekFixture } from './fixtures';
import { emitEvent, invoke, listening } from './tauriMock';

const calls = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).length;
const inspector = () => screen.getByRole('complementary', { name: 'Inspector' });
const rows = () => within(screen.getByRole('table')).getAllByRole('row').slice(1);

async function open() {
  render(<App initialPath="/monitor" />);
  await screen.findByRole('heading', { name: 'Monitor', level: 1 });
  await screen.findByRole('table');
}

test('Monitor shows the status line, grid, events and chart from the fixture', async () => {
  await open();
  expect(screen.getByText(/^1 outage this week · 1 slow period\. Recording since \d+ \w+\.$/)).toBeInTheDocument();
  expect(screen.getAllByRole('button', { name: /, (Normal|Slow|Outage|Not recorded)$/ })).toHaveLength(Math.floor((FIXTURE_NOW_MS - monitorWeekFixture().from_ms) / 3_600_000) + 1);
  expect(within(screen.getByRole('table')).getAllByRole('columnheader').map((h) => h.textContent)).toEqual([
    'When',
    'Length',
    'Layer',
    'Status',
    'What happened',
  ]);
  expect(rows()).toHaveLength(2);
  expect(rows()[0]).toHaveTextContent('12 min');
  expect(rows()[0]).toHaveTextContent('ISP');
  expect(rows()[0]).toHaveTextContent('Outage');
  expect(rows()[0]).toHaveTextContent('It was your provider. Your Wi-Fi and router were fine.');
  expect(rows()[1]).toHaveTextContent('Slow');
  expect(screen.getByRole('heading', { name: 'Latency by time of day · p95, 7-day average' })).toBeInTheDocument();
  expect(screen.getByText('slow above 150 ms')).toBeInTheDocument();
  expect(screen.getByText('Evenings (19:00\u201323:00) run about 3.0\u00d7 slower than daytime.')).toBeInTheDocument();
  expect(within(screen.getByRole('region', { name: 'Log' })).getAllByText(/started|recovered/i).length).toBeGreaterThanOrEqual(4);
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
  expect(inspector()).toHaveTextContent('ISP');
  expect(inspector()).toHaveTextContent('12%');
  expect(inspector()).toHaveTextContent('142 ms');
  const link = within(inspector()).getByRole('link', { name: 'Open diagnosis' });
  expect(link).toHaveAttribute('href', `/diagnose?incident=${incidentsFixture()[0].id}`);
});

test('clicking an hour shows its state and the minutes recorded', async () => {
  await open();
  await userEvent.click(screen.getAllByRole('button', { name: /, Outage$/ })[0]);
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
