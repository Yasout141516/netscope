import { readFileSync } from 'node:fs';
import { resolveTheme, applyTheme } from '../theme/theme';

test('follow-windows resolves by OS preference', () => {
  expect(resolveTheme('follow-windows', true)).toBe('graphite');
  expect(resolveTheme('follow-windows', false)).toBe('paper');
  expect(resolveTheme('dusk', false)).toBe('dusk');
});

test('applyTheme sets data-theme and mirrors to localStorage', () => {
  applyTheme('contrast');
  expect(document.documentElement.dataset.theme).toBe('contrast');
  expect(localStorage.getItem('netscope.theme')).toBe('contrast');
});

test('tokens.css defines all 19 tokens for all 6 themes', () => {
  const css = readFileSync('src/theme/tokens.css', 'utf8');
  for (const t of ['graphite', 'paper', 'midnight', 'forest', 'dusk', 'contrast'])
    for (const k of ['bg', 'panel', 'log', 'line', 'line2', 'hover', 'sel', 'text', 'text2', 'muted', 'dim', 'link', 'ok', 'warn', 'bad', 's1', 's2', 'pri', 'onpri'])
      expect(css).toMatch(new RegExp(`data-theme=${t}\\][^}]*--${k}:`));
});
