import { render, screen, fireEvent } from '@testing-library/react';
import { cutShortText, cellWord, eveningTakeaway, eventStatus, statusLine } from '../screens/monitorFormat';
import { WeekGrid } from '../components/WeekGrid';
import { HourChart } from '../components/HourChart';

const ev = (outage: boolean, end: number | null = 1) => ({ incident: { end_ms: end, notes: null }, outage });
const since = new Date(2026, 11, 6, 9).getTime();

test('statusLine counts outages and slow periods and names the first recorded day', () => {
  expect(statusLine({ recording_since_ms: since, events: [ev(true), ev(true), ev(false)] })).toBe(
    '2 outages this week · 1 slow period. Recording since 6 Dec.',
  );
  expect(statusLine({ recording_since_ms: since, events: [ev(true)] })).toBe('1 outage this week. Recording since 6 Dec.');
  expect(statusLine({ recording_since_ms: null, events: [ev(false), ev(false)] })).toBe('2 slow periods this week.');
});

test('statusLine says so when nothing happened', () => {
  expect(statusLine({ recording_since_ms: since, events: [] })).toBe(
    'No outages or slow periods this week. Recording since 6 Dec.',
  );
});

test('statusLine says 100+ when the list is at its cap', () => {
  const events = Array.from({ length: 100 }, (_, n) => ev(n % 2 === 0));
  expect(statusLine({ recording_since_ms: since, events })).toBe('100+ outages and slow periods this week. Recording since 6 Dec.');
  expect(statusLine({ recording_since_ms: since, events: events.slice(1) })).not.toContain('100+');
});

test('eveningTakeaway needs 1.5× and 20 ms more', () => {
  expect(eveningTakeaway(300, 100)).toBe('Evenings (19:00\u201323:00) run about 3.0\u00d7 slower than daytime.');
  expect(eveningTakeaway(40, 25)).toBeNull();
  expect(eveningTakeaway(null, 10)).toBeNull();
  expect(eveningTakeaway(120, 100)).toBeNull();
  expect(eveningTakeaway(60, 40)).toBe('Evenings (19:00\u201323:00) run about 1.5\u00d7 slower than daytime.');
});

test('cellWord maps every state', () => {
  expect(['Outage', 'Slow', 'Normal', 'NotRecorded'].map(cellWord)).toEqual(['Outage', 'Slow', 'Normal', 'Not recorded']);
});

test('eventStatus and cutShortText', () => {
  expect(eventStatus(ev(true, null))).toBe('Ongoing');
  expect(eventStatus(ev(true))).toBe('Outage');
  expect(eventStatus(ev(false))).toBe('Slow');
  expect(cutShortText('asleep')).toBe('Ended when the PC went to sleep.');
  expect(cutShortText('network changed')).toBe('Ended when the PC changed networks.');
  expect(cutShortText('monitor stopped')).toBe('Ended when NetScope stopped.');
  expect(cutShortText('x')).toBeNull();
  expect(cutShortText(null)).toBeNull();
});

const from = new Date(2026, 11, 15).getTime(); // a Tuesday
const cells = (over: Record<number, string> = {}) =>
  Array.from({ length: 168 }, (_, i) => ({ state: over[i] ?? 'Normal', minutes: 60, incident_id: null }));

test('WeekGrid labels each cell and hides slow under outages only', () => {
  const c = cells({ 0: 'Slow', 1: 'Outage', 167: 'Future' });
  const { rerender } = render(<WeekGrid fromMs={from} cells={c} outagesOnly={false} selected={null} onSelect={() => {}} />);
  expect(screen.getByRole('button', { name: 'Tuesday 00:00, Slow' })).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Tuesday 01:00, Outage' })).toBeInTheDocument();
  expect(screen.getAllByRole('button')).toHaveLength(167);
  expect(screen.getByText('today')).toBeInTheDocument();
  rerender(<WeekGrid fromMs={from} cells={c} outagesOnly selected={null} onSelect={() => {}} />);
  expect(screen.getByRole('button', { name: 'Tuesday 00:00, Normal' })).toBeInTheDocument();
});

test('WeekGrid selects on click', () => {
  const onSelect = vi.fn();
  render(<WeekGrid fromMs={from} cells={cells()} outagesOnly={false} selected={null} onSelect={onSelect} />);
  fireEvent.click(screen.getByRole('button', { name: 'Tuesday 05:00, Normal' }));
  expect(onSelect).toHaveBeenCalledWith(5);
});

test('WeekGrid draws not-recorded hours differently from normal', () => {
  render(<WeekGrid fromMs={from} cells={cells({ 1: 'NotRecorded' })} outagesOnly={false} selected={null} onSelect={() => {}} />);
  const a = screen.getByRole('button', { name: 'Tuesday 00:00, Normal' });
  const b = screen.getByRole('button', { name: 'Tuesday 01:00, Not recorded' });
  expect(b.className).not.toBe(a.className);
});

test('HourChart breaks the line at empty hours', () => {
  const hours = Array.from({ length: 24 }, (_, h) => ({ hour: h, p95_ms: h === 5 ? null : 30, minutes: 10 }));
  const { container } = render(<HourChart hours={hours} thresholdMs={100} />);
  expect(container.querySelectorAll('polyline')).toHaveLength(2);
  expect(screen.getByText('slow above 100 ms')).toBeInTheDocument();
  fireEvent.mouseOver(container.querySelector('[data-hour="3"]')!);
  expect(screen.getByText('03:00 · p95 30 ms · 10 min')).toBeInTheDocument();
});

test('WeekGrid has a text legend for every state', () => {
  render(<WeekGrid fromMs={from} cells={cells()} outagesOnly={false} selected={null} onSelect={() => {}} />);
  for (const w of ['Normal', 'Slow', 'Outage', 'Not recorded']) expect(screen.getByText(w)).toBeInTheDocument();
});
