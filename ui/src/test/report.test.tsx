import { render, screen, waitFor, within } from '@testing-library/react';
import { StrictMode } from 'react';
import { beforeEach, vi } from 'vitest';
import { InventoryReport } from '../report/InventoryReport';
import { PrintApp, resetPrintJobForTests } from '../report/PrintApp';
import { IspReport } from '../report/IspReport';
import { devicesFixture, ispReportFixture } from './fixtures';
import { invoke, mockInvoke } from './tauriMock';

beforeEach(resetPrintJobForTests);

const stat = (label: string) => screen.getByText(label).parentElement!;

test('IspReport shows placeholders, stats, rows and the how-to-read line', () => {
  const report = ispReportFixture();
  const { container } = render(<IspReport report={report} />);

  expect(container.firstElementChild).toHaveAttribute('data-theme', 'paper');
  expect(screen.getByRole('heading', { name: 'Internet service complaint: 6 Dec\u201313 Dec' })).toBeInTheDocument();
  expect(screen.getByText('Acme Broadband')).toBeInTheDocument();
  expect(screen.getByText('HomeNet')).toBeInTheDocument();
  expect(screen.getByText('Generated 13 Dec 2026')).toBeInTheDocument();
  expect(screen.getByText('Customer: [YOUR NAME]')).toBeInTheDocument();
  expect(screen.getByText('Account: [ACCOUNT NO.]')).toBeInTheDocument();

  expect(within(stat('Outages')).getByText('1 \u00b7 12 min')).toBeInTheDocument();
  expect(within(stat('Slow periods')).getByText('1 \u00b7 9 min')).toBeInTheDocument();
  expect(within(stat('Evening latency (p95)')).getByText('61 ms')).toBeInTheDocument();
  expect(within(stat('Daytime latency (p95)')).getByText('24 ms')).toBeInTheDocument();

  expect(screen.getByText(report.summary)).toBeInTheDocument();
  const headers = screen.getAllByRole('columnheader').map((h) => h.textContent);
  expect(headers).toEqual(['When', 'Length', 'Status', 'What was measured', 'Cause']);
  const rows = screen.getAllByRole('row').slice(1);
  expect(rows).toHaveLength(2);
  const first = within(rows[0]).getAllByRole('cell').map((c) => c.textContent);
  expect(first).toEqual([
    '12 Dec 21:31\u201321:43',
    '12 min',
    'Outage',
    report.incidents[0].measured,
    'Inside your provider\u2019s network',
  ]);
  const second = within(rows[1]).getAllByRole('cell');
  expect(second[1]).toHaveTextContent('9 min');
  expect(second[2]).toHaveTextContent('Slow');
  expect(within(second[3]).getByText('Ended when the PC went to sleep.')).toBeInTheDocument();

  expect(screen.getByText('How to read this')).toBeInTheDocument();
  expect(screen.getByText(report.how_to_read)).toBeInTheDocument();
  expect(screen.getByText('Measured by NetScope on this PC. Nothing was uploaded.')).toBeInTheDocument();
  expect(screen.queryByText(/little data|Only \d+ hours/)).toBeNull();
});

test('IspReport falls back to your provider when none is set', () => {
  const base = ispReportFixture();
  render(<IspReport report={ispReportFixture({ meta: { ...base.meta, provider: null } })} />);
  expect(screen.getByText('your provider')).toBeInTheDocument();
});

test('IspReport never prints the left-out counts', () => {
  const { container } = render(
    <IspReport report={ispReportFixture({ left_out: [{ reason: 'YourSide', count: 4 }, { reason: 'DnsOnly', count: 913 }] })} />,
  );
  const text = container.textContent ?? '';
  expect(text).not.toMatch(/left out|your side|DNS only|resolver/i);
  expect(text).not.toContain('YourSide');
  expect(text).not.toContain('913');
});

test('IspReport shows Not determined as written', () => {
  render(<IspReport report={ispReportFixture()} />);
  expect(screen.getByRole('cell', { name: 'Not determined' })).toBeInTheDocument();
});

test('IspReport shows the little-data warning when set', () => {
  render(<IspReport report={ispReportFixture({ little_data: 'Only 6 hours were recorded in this period.' })} />);
  expect(screen.getByText('Only 6 hours were recorded in this period.')).toBeInTheDocument();
});

test('InventoryReport skips hidden devices', () => {
  const list = devicesFixture();
  list.devices[1] = { ...list.devices[1], hidden: true };
  const { container } = render(<InventoryReport list={list} label="HomeNet" generatedMs={Date.UTC(2026, 11, 13, 9, 0)} />);

  expect(container.firstElementChild).toHaveAttribute('data-theme', 'paper');
  expect(screen.getByRole('heading', { name: 'Network inventory: HomeNet' })).toBeInTheDocument();
  expect(screen.getByText('Includes open ports per device.')).toBeInTheDocument();
  const headers = screen.getAllByRole('columnheader').map((h) => h.textContent);
  expect(headers).toEqual(['Name', 'IP', 'MAC', 'Brand', 'Kind', 'First seen', 'Open ports']);
  expect(screen.getAllByRole('row')).toHaveLength(5);
  expect(screen.queryByText('Living room TV')).toBeNull();
  expect(screen.getByRole('rowheader', { name: 'Router' })).toBeInTheDocument();
  expect(screen.getByText('53 DNS, 80 web admin, 1900 UPnP')).toBeInTheDocument();
});

const calls = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd).length;

test('PrintApp renders the job in Paper and then calls print_ready', async () => {
  mockInvoke('get_print_job', () => ({ Inventory: { list: devicesFixture(), generated_ms: Date.UTC(2026, 11, 13, 9, 0), label: 'HomeNet' } }));
  mockInvoke('print_ready', null);
  render(<PrintApp />);
  expect(await screen.findByRole('heading', { name: 'Network inventory: HomeNet' })).toBeInTheDocument();
  expect(document.documentElement.dataset.theme).toBe('paper');
  await waitFor(() => expect(calls('print_ready')).toBe(1));
  const order = invoke.mock.calls.map((c) => c[0]);
  expect(order.indexOf('get_print_job')).toBeLessThan(order.indexOf('print_ready'));
});

test('PrintApp renders an ISP job', async () => {
  mockInvoke('get_print_job', () => ({ Isp: ispReportFixture() }));
  mockInvoke('print_ready', null);
  render(<PrintApp />);
  expect(await screen.findByText('Not determined')).toBeInTheDocument();
  await waitFor(() => expect(calls('print_ready')).toBe(1));
});

test('PrintApp with no job still calls print_ready', async () => {
  mockInvoke('get_print_job', null);
  mockInvoke('print_ready', null);
  render(<PrintApp />);
  expect(await screen.findByText('Nothing to print.')).toBeInTheDocument();
  await waitFor(() => expect(calls('print_ready')).toBe(1));
});

test('PrintApp reads the job once across StrictMode and a second mount', async () => {
  let first = true;
  mockInvoke('get_print_job', () => {
    const v = first ? { Isp: ispReportFixture() } : null;
    first = false;
    return v;
  });
  mockInvoke('print_ready', null);
  const view = render(
    <StrictMode>
      <PrintApp />
    </StrictMode>,
  );
  await screen.findByText('Not determined');
  await waitFor(() => expect(calls('print_ready')).toBe(1));
  view.unmount();
  render(<PrintApp />);
  expect(await screen.findByText('Not determined')).toBeInTheDocument();
  expect(calls('get_print_job')).toBe(1);
  expect(calls('print_ready')).toBe(1);
});

test('PrintApp still calls print_ready once when animation frames never fire', async () => {
  const frames = vi.spyOn(window, 'requestAnimationFrame').mockImplementation(() => 0);
  try {
    mockInvoke('get_print_job', () => ({ Isp: ispReportFixture() }));
    mockInvoke('print_ready', null);
    render(<PrintApp />);
    expect(await screen.findByText('Not determined')).toBeInTheDocument();
    await waitFor(() => expect(calls('print_ready')).toBe(1), { timeout: 1000 });
    await new Promise((r) => setTimeout(r, 300));
    expect(calls('print_ready')).toBe(1);
  } finally {
    frames.mockRestore();
  }
});
