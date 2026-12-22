import AxeBuilder from '@axe-core/playwright';
import { expect, test } from '@playwright/test';
import { ispReportFixture } from '../src/test/fixtures';
import { installMockIpc } from './mock-ipc';

const routes = ['/', '/devices', '/wifi', '/diagnose', '/monitor', '/reports', '/security', '/settings'];
const headings: Record<string, string> = {
  '/devices': 'Devices',
  '/wifi': 'Wi-Fi',
  '/diagnose': 'Diagnose',
  '/monitor': 'Monitor',
  '/reports': 'Reports',
  '/security': 'Security',
  '/settings': 'Settings',
};
const themes = ['graphite', 'paper', 'midnight', 'forest', 'dusk', 'contrast'];

for (const theme of themes) {
  for (const route of routes) {
    test(`${route} in ${theme}: no console errors, no serious axe violations`, async ({ page }) => {
      const errors: string[] = [];
      page.on('console', (m) => m.type() === 'error' && errors.push(m.text()));
      page.on('pageerror', (e) => errors.push(e.message));
      await page.addInitScript((t) => localStorage.setItem('netscope.theme', t), theme);
      await installMockIpc(page, theme);
      // Diagnose opens on the diagnosed past incident, so the whole screen (verdict, layers, chart, route) is checked.
      await page.goto(route === '/diagnose' ? '/diagnose?incident=7' : route);
      // Per-route readiness: Overview waits for fixture data to render, the rest for their heading.
      if (route === '/') {
        await page.getByText('All layers healthy now.').waitFor();
        await page.getByRole('cell', { name: 'Router' }).waitFor();
      } else if (route === '/devices') {
        await page.getByRole('cell', { name: '192.168.0.1', exact: true }).waitFor();
      } else if (route === '/wifi') {
        await page.getByRole('button', { name: 'Flat-3B', exact: true }).waitFor();
        await page.getByRole('heading', { name: /^Networks per channel/ }).waitFor();
        await page.getByRole('heading', { name: 'Channel advisor', exact: true }).waitFor();
      } else if (route === '/monitor') {
        await page.getByRole('heading', { name: 'Monitor', exact: true }).waitFor();
        await page.getByRole('button', { name: /^(Mon|Tue|Wed|Thu|Fri|Sat|Sun)\w* \d\d:00, / }).first().waitFor();
      } else if (route === '/reports') {
        await page.getByRole('heading', { name: 'Reports', exact: true }).waitFor();
        await page.getByRole('heading', { name: /^Internet service complaint/ }).waitFor();
      } else if (route === '/security') {
        await page.getByRole('button', { name: 'Telnet is open on Living room TV' }).waitFor();
        await page.getByRole('heading', { name: 'Exposure by device' }).waitFor();
      } else if (route === '/diagnose') {
        await page.getByText('It was your provider. Your Wi-Fi and router were fine.').waitFor();
      } else {
        await page.getByRole('heading', { name: headings[route], exact: true }).waitFor();
      }
      expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe(theme);
      const r = await new AxeBuilder({ page }).analyze();
      expect(r.violations.filter((v) => ['serious', 'critical'].includes(v.impact ?? ''))).toEqual([]);
      expect(errors).toEqual([]);
    });
  }
}

// Diagnose's other states: "Right now" before a run, and a network with no recorded problems.
const diagnoseStates: { name: string; overrides: Record<string, unknown>; ready: string }[] = [
  { name: 'right now before a run', overrides: {}, ready: 'Run a test to check every layer now.' },
  {
    name: 'no incidents',
    overrides: { list_incidents: [] },
    ready: 'No problems recorded on this network yet. Run a test any time.',
  },
];

for (const theme of themes) {
  for (const state of diagnoseStates) {
    test(`/diagnose ${state.name} in ${theme}: no console errors, no serious axe violations`, async ({ page }) => {
      const errors: string[] = [];
      page.on('console', (m) => m.type() === 'error' && errors.push(m.text()));
      page.on('pageerror', (e) => errors.push(e.message));
      await page.addInitScript((t) => localStorage.setItem('netscope.theme', t), theme);
      await installMockIpc(page, theme, state.overrides);
      await page.goto('/diagnose');
      await page.getByText(state.ready).waitFor();
      expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe(theme);
      const r = await new AxeBuilder({ page }).analyze();
      expect(r.violations.filter((v) => ['serious', 'critical'].includes(v.impact ?? ''))).toEqual([]);
      expect(errors).toEqual([]);
    });
  }
}

// The hidden print window loads `/?print=1` and renders one Paper report from its job.
test('/?print=1 renders the Paper report: no console errors, no serious axe violations', async ({ page }) => {
  const errors: string[] = [];
  page.on('console', (m) => m.type() === 'error' && errors.push(m.text()));
  page.on('pageerror', (e) => errors.push(e.message));
  await installMockIpc(page, 'paper', { get_print_job: { Isp: ispReportFixture() }, print_ready: null });
  await page.goto('/?print=1');
  await page.getByRole('heading', { name: /^Internet service complaint/ }).waitFor();
  expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe('paper');
  const r = await new AxeBuilder({ page }).analyze();
  expect(r.violations.filter((v) => ['serious', 'critical'].includes(v.impact ?? ''))).toEqual([]);
  expect(errors).toEqual([]);
});
