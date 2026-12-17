import AxeBuilder from '@axe-core/playwright';
import { expect, test } from '@playwright/test';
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
