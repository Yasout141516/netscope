import type { Page } from '@playwright/test';
import type { ThemeChoice } from '../src/ipc/bindings';
import {
  devicesFixture,
  diagnosisFixture,
  inventoryFixture,
  ispReportFixture,
  incidentsFixture,
  monitorWeekFixture,
  overviewFixture,
  securityViewFixture,
  settingsFixture,
  statusFixture,
  wifiFixture,
} from '../src/test/fixtures';

const THEME_CHOICE: Record<string, ThemeChoice> = {
  graphite: 'Graphite',
  paper: 'Paper',
  midnight: 'Midnight',
  forest: 'Forest',
  dusk: 'Dusk',
  contrast: 'Contrast',
};

type Responses = Record<string, unknown>;

/**
 * Installs a fake `window.__TAURI_INTERNALS__` before the app loads, so the built UI
 * runs in a plain browser. `theme` is the resolved theme id under test; get_settings
 * answers with the matching ThemeChoice so the backend never switches it away.
 * `overrides` replaces individual command responses.
 */
export async function installMockIpc(page: Page, theme = 'graphite', overrides: Responses = {}): Promise<void> {
  const responses: Responses = {
    get_overview: overviewFixture(),
    get_settings: settingsFixture({ theme: THEME_CHOICE[theme] ?? 'Graphite' }),
    get_status: statusFixture(),
    list_incidents: incidentsFixture(),
    run_diagnosis: diagnosisFixture(),
    get_incident_diagnosis: diagnosisFixture(),
    list_devices: devicesFixture(),
    scan_devices: null,
    get_wifi: wifiFixture(),
    get_monitor_week: monitorWeekFixture(),
    scan_wifi: wifiFixture(),
    open_location_settings: null,
    get_security: securityViewFixture(),
    get_security_badge: securityViewFixture().open_review,
    run_security_check: securityViewFixture(),
    set_finding_status: securityViewFixture(),
    open_router_page: null,
    identify_device: null,
    rename_device: null,
    set_device_known: null,
    merge_devices: null,
    get_isp_report: ispReportFixture(),
    get_inventory: inventoryFixture(),
    set_isp_name: 'Acme Broadband',
    export_isp_pdf: 'Saved',
    export_inventory_pdf: 'Saved',
    export_inventory_csv: 'Saved',
    set_theme: null,
    set_density: null,
    set_network_profile: null,
    ...overrides,
  };

  await page.addInitScript((res: Responses) => {
    const w = window as unknown as Record<string, any>;
    const callbacks = new Map<number, (data: unknown) => void>();
    const listeners = new Map<string, number[]>();
    let nextId = 1;

    w.__TAURI_INTERNALS__ = {
      metadata: {
        currentWindow: { label: 'main' },
        currentWebview: { windowLabel: 'main', label: 'main' },
      },
      transformCallback(cb: (data: unknown) => void) {
        const id = nextId++;
        callbacks.set(id, cb);
        return id;
      },
      unregisterCallback(id: number) {
        callbacks.delete(id);
      },
      convertFileSrc: (p: string) => p,
      async invoke(cmd: string, args?: Record<string, any>) {
        if (cmd === 'plugin:event|listen') {
          const list = listeners.get(args!.event) ?? [];
          list.push(args!.handler);
          listeners.set(args!.event, list);
          return args!.handler;
        }
        if (cmd === 'plugin:event|unlisten') {
          const list = listeners.get(args!.event) ?? [];
          const i = list.indexOf(args!.eventId);
          if (i >= 0) list.splice(i, 1);
          return null;
        }
        if (cmd.startsWith('plugin:window|') || cmd.startsWith('plugin:webview|')) return null;
        if (!(cmd in res)) throw new Error(`unmocked command: ${cmd}`);
        return res[cmd];
      },
    };
    w.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener: () => {} };
  }, responses);
}
