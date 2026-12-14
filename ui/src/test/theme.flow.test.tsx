import { vi } from 'vitest';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { act } from 'react';
import { App } from '../App';
import { THEMES } from '../theme/theme';
import { invoke, mockInvoke } from './tauriMock';

function mockMedia(dark: boolean) {
  const subs = new Set<() => void>();
  const state = { dark };
  window.matchMedia = ((q: string) => ({
    get matches() {
      return q.includes('dark') ? state.dark : false;
    },
    media: q,
    addEventListener: (_: string, cb: () => void) => subs.add(cb),
    removeEventListener: (_: string, cb: () => void) => subs.delete(cb),
  })) as unknown as typeof window.matchMedia;
  return {
    flip(next: boolean) {
      state.dark = next;
      act(() => subs.forEach((cb) => cb()));
    },
  };
}

afterEach(() => {
  // @ts-expect-error restore jsdom's lack of matchMedia
  delete window.matchMedia;
});

test('settings from the backend are the source of truth for the theme', async () => {
  mockInvoke('get_settings', { theme: 'Dusk', density: 'Comfortable' });
  render(<App initialPath="/" />);
  await vi.waitFor(() => expect(document.documentElement.dataset.theme).toBe('dusk'));
  expect(localStorage.getItem('netscope.theme')).toBe('dusk');
});

test('picking a theme saves it with set_theme', async () => {
  render(<App initialPath="/settings" />);
  await userEvent.click(await screen.findByRole('button', { name: /paper/i }));
  expect(invoke).toHaveBeenCalledWith('set_theme', { theme: 'Paper' });
});

test('follow windows re-renders the theme label when the OS flips', async () => {
  const media = mockMedia(true);
  mockInvoke('get_settings', { theme: 'FollowWindows', density: 'Comfortable' });
  render(<App initialPath="/" />);
  expect(await screen.findByText('theme: Graphite')).toBeInTheDocument();
  media.flip(false);
  expect(await screen.findByText('theme: Paper')).toBeInTheDocument();
  expect(document.documentElement.dataset.theme).toBe('paper');
});

test('turning Follow Windows off keeps the theme that was showing', async () => {
  mockMedia(false);
  mockInvoke('get_settings', { theme: 'FollowWindows', density: 'Comfortable' });
  render(<App initialPath="/settings" />);
  const sw = await screen.findByRole('switch', { name: /follow windows/i });
  await vi.waitFor(() => expect(sw).toBeChecked());
  await userEvent.click(sw);
  expect(document.documentElement.dataset.theme).toBe('paper');
  expect(invoke).toHaveBeenCalledWith('set_theme', { theme: 'Paper' });
  expect(THEMES.length).toBe(6);
});

test('a failed theme save keeps the theme and says so', async () => {
  mockInvoke('set_theme', new Error('disk full'));
  vi.spyOn(console, 'warn').mockImplementation(() => {});
  render(<App initialPath="/settings" />);
  await userEvent.click(await screen.findByRole('button', { name: /paper/i }));
  expect(await screen.findByText(/Couldn’t save this theme/)).toBeInTheDocument();
  expect(document.documentElement.dataset.theme).toBe('paper');
});
