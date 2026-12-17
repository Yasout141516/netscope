import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { vi } from 'vitest';
import { App } from '../App';
import { LatencyChart } from '../components/LatencyChart';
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
  expect(within(moved).getByText('resolve 3 names')).toBeInTheDocument();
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
