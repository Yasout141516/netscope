import { useSyncExternalStore } from 'react';

export type ThemeId = 'graphite' | 'paper' | 'midnight' | 'forest' | 'dusk' | 'contrast';
export type ThemeChoice = ThemeId | 'follow-windows';

export const THEMES: { id: ThemeId; name: string; kind: string }[] = [
  { id: 'graphite', name: 'Graphite', kind: 'Dark' },
  { id: 'paper', name: 'Paper', kind: 'Light' },
  { id: 'midnight', name: 'Midnight', kind: 'Dark' },
  { id: 'forest', name: 'Forest', kind: 'Dark' },
  { id: 'dusk', name: 'Dusk', kind: 'Dark' },
  { id: 'contrast', name: 'High Contrast', kind: 'Accessibility' },
];

const THEME_KEY = 'netscope.theme';
const CHOICE_KEY = 'netscope.theme-choice';

export function resolveTheme(choice: ThemeChoice, prefersDark: boolean): ThemeId {
  if (choice === 'follow-windows') return prefersDark ? 'graphite' : 'paper';
  return choice;
}

/** Sets data-theme and mirrors the resolved id for the pre-paint script in index.html. */
export function applyTheme(id: ThemeId): void {
  document.documentElement.dataset.theme = id;
  try {
    localStorage.setItem(THEME_KEY, id);
  } catch {
    /* storage unavailable: the theme still applies for this session */
  }
}

function isThemeId(v: unknown): v is ThemeId {
  return THEMES.some((t) => t.id === v);
}

export function prefersDark(): boolean {
  return typeof window.matchMedia !== 'function' || window.matchMedia('(prefers-color-scheme: dark)').matches;
}

function readChoice(): ThemeChoice {
  try {
    const v = localStorage.getItem(CHOICE_KEY);
    if (v === 'follow-windows' || isThemeId(v)) return v;
  } catch {
    /* fall through */
  }
  return 'graphite';
}

const listeners = new Set<() => void>();
let current: ThemeChoice | null = null;

function choice(): ThemeChoice {
  return (current ??= readChoice());
}

/** Remember the user's choice (a theme or follow-windows) and apply it now. */
export function setThemeChoice(next: ThemeChoice): void {
  current = next;
  try {
    localStorage.setItem(CHOICE_KEY, next);
  } catch {
    /* ignore */
  }
  applyTheme(resolveTheme(next, prefersDark()));
  listeners.forEach((l) => l());
}

/** Re-apply the stored choice, e.g. at startup or when Windows flips light/dark. */
export function syncTheme(): void {
  current = readChoice();
  applyTheme(resolveTheme(current, prefersDark()));
  listeners.forEach((l) => l());
}

function subscribe(l: () => void): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

export function useThemeChoice(): ThemeChoice {
  return useSyncExternalStore(subscribe, choice);
}

/** The theme actually on screen for a given choice. */
export function useActiveTheme(): ThemeId {
  const c = useThemeChoice();
  return resolveTheme(c, prefersDark());
}
