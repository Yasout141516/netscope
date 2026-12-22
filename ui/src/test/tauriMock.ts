import { act, screen } from '@testing-library/react';
import { vi } from 'vitest';
import { devicesFixture, inventoryFixture, ispReportFixture, monitorWeekFixture, overviewFixture, securityViewFixture, settingsFixture, statusFixture, wifiFixture } from './fixtures';

type Handler = unknown | ((args: Record<string, unknown> | undefined) => unknown);

const handlers = new Map<string, Handler>();
const listeners = new Map<string, Set<(e: { event: string; id: number; payload: unknown }) => void>>();

/** Stands in for `@tauri-apps/api/core`'s invoke. Unmocked commands reject. */
export const invoke = vi.fn(async (cmd: string, args?: Record<string, unknown>) => {
  if (!handlers.has(cmd)) throw new Error(`unmocked command: ${cmd}`);
  const h = handlers.get(cmd);
  const v = typeof h === 'function' ? (h as (a?: Record<string, unknown>) => unknown)(args) : h;
  if (v instanceof Error) throw v;
  return v;
});

/** Stands in for `@tauri-apps/api/event`'s listen. */
export const listen = vi.fn(async (name: string, cb: (e: { event: string; id: number; payload: unknown }) => void) => {
  let set = listeners.get(name);
  if (!set) listeners.set(name, (set = new Set()));
  set.add(cb);
  return () => set.delete(cb);
});

export function mockInvoke(cmd: string, value: Handler): void {
  handlers.set(cmd, value);
}

/** Delivers a backend event to every listener, inside act. */
export function emitEvent(name: string, payload: unknown): void {
  act(() => {
    listeners.get(name)?.forEach((cb) => cb({ event: name, id: 0, payload }));
  });
}

/** How many times `cmd` was invoked. */
export const calls = (cmd: string): number => invoke.mock.calls.filter((c) => c[0] === cmd).length;

/** The arguments of each `cmd` invocation, oldest first. */
export const callArgs = (cmd: string): unknown[] => invoke.mock.calls.filter((c) => c[0] === cmd).map((c) => c[1]);

/** The screen's Inspector panel. */
export const inspector = (): HTMLElement => screen.getByRole('complementary', { name: 'Inspector' });

/** The monitor moved to another network (an Unknown one, not on a VPN). */
export function emitNetworkChange(label: string, networkId = 'zzzz'): void {
  emitEvent('network-changed', { network_id: networkId, label, profile: 'Unknown', vpn: false, identity_fallback: false });
}

/** Resolves once the app has subscribed to `name`. */
export async function listening(name: string): Promise<void> {
  await vi.waitFor(() => expect(listeners.get(name)?.size ?? 0).toBeGreaterThan(0));
}

/** Calm defaults: a healthy Home network, Graphite theme. */
export function resetTauriMock(): void {
  handlers.clear();
  listeners.clear();
  invoke.mockClear();
  listen.mockClear();
  mockInvoke('get_overview', () => overviewFixture());
  mockInvoke('get_settings', settingsFixture());
  mockInvoke('get_status', statusFixture());
  mockInvoke('set_theme', null);
  mockInvoke('set_density', null);
  mockInvoke('set_network_profile', null);
  mockInvoke('list_devices', () => devicesFixture());
  mockInvoke('scan_devices', { found: 5, new_devices: [], baseline: false, sweep_ms: 3300, total_ms: 4000, addresses: 253, capped_from: null });
  mockInvoke('identify_device', () => devicesFixture().devices[0]);
  mockInvoke('rename_device', null);
  mockInvoke('set_device_known', null);
  mockInvoke('merge_devices', null);
  mockInvoke('get_wifi', () => wifiFixture());
  mockInvoke('scan_wifi', () => wifiFixture());
  mockInvoke('open_location_settings', null);
  mockInvoke('get_monitor_week', () => monitorWeekFixture());
  mockInvoke('get_isp_report', () => ispReportFixture({ plain_text: 'NetScope summary for Acme Broadband.' }));
  mockInvoke('get_inventory', () => inventoryFixture());
  mockInvoke('set_isp_name', (a: Record<string, unknown> | undefined) => String(a?.name ?? '').trim());
  mockInvoke('export_isp_pdf', 'Saved');
  mockInvoke('export_inventory_pdf', 'Saved');
  mockInvoke('export_inventory_csv', 'Saved');
  mockInvoke('get_security', () => securityViewFixture());
  mockInvoke('get_security_badge', 0);
  mockInvoke('run_security_check', () => securityViewFixture());
  mockInvoke('set_finding_status', () => securityViewFixture());
  mockInvoke('open_router_page', null);
}
