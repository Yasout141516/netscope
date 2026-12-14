import AxeBuilder from '@axe-core/playwright';
import { expect, test } from '@playwright/test';
import { installMockIpc } from './mock-ipc';

const routes = ['/', '/devices', '/wifi', '/diagnose', '/monitor', '/reports', '/security', '/settings'];
const themes = ['graphite', 'paper', 'midnight', 'forest', 'dusk', 'contrast'];

for (const theme of themes) {
  for (const route of routes) {
    test(`${route} in ${theme}: no console errors, no serious axe violations`, async ({ page }) => {
      const errors: string[] = [];
      page.on('console', (m) => m.type() === 'error' && errors.push(m.text()));
      page.on('pageerror', (e) => errors.push(e.message));
      await page.addInitScript((t) => localStorage.setItem('netscope.theme', t), theme);
      await installMockIpc(page, theme);
      await page.goto(route);
      await page.getByRole('main').waitFor();
      expect(await page.evaluate(() => document.documentElement.dataset.theme)).toBe(theme);
      const r = await new AxeBuilder({ page }).analyze();
      expect(r.violations.filter((v) => ['serious', 'critical'].includes(v.impact ?? ''))).toEqual([]);
      expect(errors).toEqual([]);
    });
  }
}
