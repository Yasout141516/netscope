import { act, render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { vi } from 'vitest';
import { App } from '../App';
import { inventoryFixture, ispReportFixture, statusFixture } from './fixtures';
import { emitEvent, invoke, listening, mockInvoke } from './tauriMock';

const inspector = () => screen.getByRole('complementary', { name: 'Inspector' });
const calls = (cmd: string) => invoke.mock.calls.filter((c) => c[0] === cmd);
const tz = -new Date().getTimezoneOffset();

async function open() {
  render(<App initialPath="/reports" />);
  await screen.findByRole('heading', { name: 'Reports', level: 1 });
  await screen.findByRole('heading', { name: /^Internet service complaint/ });
}

test('Reports shows the ISP preview with the fixture and switches to 30 days', async () => {
  await open();
  expect(
    screen.getByText("Turn what NetScope recorded into a document you can send. Reports are built on this PC from the monitor's log."),
  ).toBeInTheDocument();
  expect(screen.getByRole('button', { name: /ISP complaint/ })).toHaveTextContent('2 incidents');
  expect(screen.getByRole('button', { name: /Network inventory/ })).toHaveTextContent(`${inventoryFixture().devices.filter((d) => !d.hidden).length} devices`);
  expect(screen.getByText('Rendered on this PC. Nothing is uploaded.')).toBeInTheDocument();
  expect(calls('get_isp_report')[0][1]).toEqual({ req: { period: 'Days7', tz_offset_min: tz } });

  await userEvent.click(screen.getByRole('button', { name: 'Last 30 days' }));
  await vi.waitFor(() => expect(calls('get_isp_report').at(-1)![1]).toEqual({ req: { period: 'Days30', tz_offset_min: tz } }));
  expect(screen.getByRole('button', { name: 'Last 30 days' })).toHaveAttribute('aria-pressed', 'true');
});

test('Copy summary writes the plain text and says Copied', async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
  await open();
  await userEvent.click(screen.getByRole('button', { name: /Copy summary/ }));
  expect(writeText).toHaveBeenCalledWith('NetScope summary for Acme Broadband.');
  expect(await within(inspector()).findByText('Copied')).toBeInTheDocument();
});

test('E exports the PDF; a PrintDialog outcome shows the fallback sentence', async () => {
  await open();
  mockInvoke('export_isp_pdf', 'PrintDialog');
  await userEvent.keyboard('e');
  expect(await screen.findByText("Couldn't save the PDF directly \u2014 use Print \u2192 Save as PDF")).toBeInTheDocument();
  expect(calls('export_isp_pdf')[0][1]).toEqual({ req: { period: 'Days7', tz_offset_min: tz } });

  mockInvoke('export_isp_pdf', new Error('An export is already running.'));
  await userEvent.keyboard('e');
  expect(await screen.findByText('An export is already running.')).toBeInTheDocument();
  expect(screen.queryByText(/Couldn.t save the PDF directly/)).toBeNull();

  mockInvoke('export_isp_pdf', 'Cancelled');
  await userEvent.keyboard('e');
  await vi.waitFor(() => expect(screen.queryByText('An export is already running.')).toBeNull());
});

test('the provider field saves on blur and the preview updates', async () => {
  let name = 'Acme Broadband';
  mockInvoke('get_settings', () => ({ theme: 'Graphite', density: 'Comfortable', isp_name: name }));
  mockInvoke('set_isp_name', (a: { name: string } | undefined) => (name = (a?.name ?? '').trim()));
  mockInvoke('get_isp_report', () => {
    const r = ispReportFixture();
    return { ...r, meta: { ...r.meta, provider: name } };
  });
  await open();
  const field = await screen.findByRole('textbox', { name: 'Your provider' });
  await vi.waitFor(() => expect(field).toHaveValue('Acme Broadband'));
  await userEvent.clear(field);
  await userEvent.type(field, '  Zeta Net ');
  await userEvent.tab();
  await vi.waitFor(() => expect(calls('set_isp_name')[0][1]).toEqual({ name: '  Zeta Net ' }));
  expect(await screen.findByText('Zeta Net')).toBeInTheDocument();
  expect(field).toHaveValue('Zeta Net');
});

test('left-out reasons are listed in the inspector, never in the preview', async () => {
  mockInvoke('get_isp_report', () =>
    ispReportFixture({
      left_out: [
        { reason: 'YourSide', count: 4 },
        { reason: 'DnsOnly', count: 1 },
        { reason: 'Ongoing', count: 0 },
        { reason: 'NoVerdict', count: 2 },
      ],
    }),
  );
  await open();
  const i = within(inspector());
  expect(i.getByText('4 incidents caused on your side are left out')).toBeInTheDocument();
  expect(i.getByText('1 DNS-only incident is left out (resolver not known)')).toBeInTheDocument();
  expect(i.getByText('2 incidents with no diagnosis are left out')).toBeInTheDocument();
  expect(i.queryByText(/still going on/)).toBeNull();
  const preview = screen.getByRole('region', { name: 'Report preview' });
  expect(within(preview).queryByText(/left out/)).toBeNull();
});

test('inventory on a network that is not home explains why', async () => {
  mockInvoke('get_status', statusFixture({ network: { ...statusFixture().network!, profile: 'NotMine' } }));
  mockInvoke('get_inventory', new Error("Inventory is available on networks you've marked as home."));
  await open();
  const item = screen.getByRole('button', { name: /Network inventory/ });
  expect(item).toHaveTextContent('Home networks only');
  await userEvent.click(item);
  expect(await screen.findByText("Inventory is available on networks you've marked as home.")).toBeInTheDocument();
  expect(screen.queryByRole('heading', { name: /^Network inventory:/ })).toBeNull();
});

test("a network change drops the old network's report while the new one loads", async () => {
  await open();
  const preview = () => within(screen.getByRole('region', { name: 'Report preview' }));
  expect(preview().getByText('HomeNet')).toBeInTheDocument();
  mockInvoke('get_isp_report', () => new Promise(() => {}));
  await listening('network-changed');
  emitEvent('network-changed', { network_id: 'zzzz', label: 'Cafe', profile: 'Unknown', vpn: false, identity_fallback: false });
  await vi.waitFor(() => expect(screen.queryByRole('heading', { name: /^Internet service complaint/ })).toBeNull());
});

test('a devices event refetches the inventory; an incident event refetches only the ISP report', async () => {
  await open();
  await listening('devices-changed');
  const count = (cmd: string) => calls(cmd).length;
  const inventory = count('get_inventory');
  const isp = count('get_isp_report');
  emitEvent('devices-changed', {});
  await vi.waitFor(() => expect(count('get_inventory')).toBeGreaterThan(inventory));
  expect(count('get_isp_report')).toBe(isp);

  const afterDevices = count('get_inventory');
  emitEvent('incident', { Opened: {} });
  await vi.waitFor(() => expect(count('get_isp_report')).toBeGreaterThan(isp));
  expect(count('get_inventory')).toBe(afterDevices);
});

test('two E presses in the same tick start one export', async () => {
  await open();
  mockInvoke('export_isp_pdf', () => new Promise((r) => setTimeout(() => r('Saved'), 50)));
  act(() => {
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'e' }));
    window.dispatchEvent(new KeyboardEvent('keydown', { key: 'e' }));
  });
  await vi.waitFor(() => expect(calls('export_isp_pdf')).toHaveLength(1));
  await new Promise((r) => setTimeout(r, 100));
  expect(calls('export_isp_pdf')).toHaveLength(1);
});

test('a provider name that failed to save is sent again on the next blur', async () => {
  let fail = true;
  mockInvoke('set_isp_name', (a: { name: string } | undefined) => {
    if (fail) return new Error("Couldn't save.");
    return (a?.name ?? '').trim();
  });
  await open();
  const field = await screen.findByRole('textbox', { name: 'Your provider' });
  await userEvent.clear(field);
  await userEvent.type(field, 'Zeta Net');
  await userEvent.tab();
  expect(await screen.findByText("Couldn't save.")).toBeInTheDocument();
  fail = false;
  await userEvent.click(field);
  await userEvent.tab();
  await vi.waitFor(() => expect(calls('set_isp_name')).toHaveLength(2));
  expect(calls('set_isp_name')[1][1]).toEqual({ name: 'Zeta Net' });
});
