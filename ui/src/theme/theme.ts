import { useSyncExternalStore } from 'react';
import { commands } from '../ipc/bindings';
import type { ThemeChoice as BackendThemeChoice } from '../ipc/bindings';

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

/** The one place the UI's theme ids meet the backend's enum names. */
const BACKEND: Record<ThemeChoice, BackendThemeChoice> = {
  graphite: 'Graphite',
  paper: 'Paper',
  midnight: 'Midnight',
  forest: 'Forest',
  dusk: 'Dusk',
  contrast: 'Contrast',
  'follow-windows': 'FollowWindows',
};

export function toBackendTheme(choice: ThemeChoice): BackendThemeChoice {
  return BACKEND[choice];
}

export function fromBackendTheme(choice: BackendThemeChoice): ThemeChoice {
  return (Object.keys(BACKEND) as ThemeChoice[]).find((k) => BACKEND[k] === choice) ?? 'graphite';
}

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

function notify(): void {
  listeners.forEach((l) => l());
}

/**
 * Applies a choice (a theme or follow-windows) now and mirrors it to
 * localStorage so the pre-paint script avoids a flash. The backend's settings
 * are the source of truth: pass `persist: false` when the choice came from them.
 */
export async function setThemeChoice(next: ThemeChoice, opts: { persist?: boolean } = {}): Promise<boolean> {
  current = next;
  try {
    localStorage.setItem(CHOICE_KEY, next);
  } catch {
    /* ignore */
  }
  applyTheme(resolveTheme(next, prefersDark()));
  notify();
  if (opts.persist === false) return true;
  // The theme stays applied for this session even if saving fails.
  try {
    await commands.setTheme(toBackendTheme(next));
    return true;
  } catch (e) {
    console.warn('could not save theme', e);
    return false;
  }
}

/** Re-apply the current choice, e.g. when Windows flips light/dark. */
export function syncTheme(): void {
  applyTheme(resolveTheme(choice(), prefersDark()));
  notify();
}

function subscribe(l: () => void): () => void {
  listeners.add(l);
  return () => listeners.delete(l);
}

export function useThemeChoice(): ThemeChoice {
  return useSyncExternalStore(subscribe, choice);
}

function subscribeDark(l: () => void): () => void {
  if (typeof window.matchMedia !== 'function') return () => {};
  const mq = window.matchMedia('(prefers-color-scheme: dark)');
  mq.addEventListener('change', l);
  return () => mq.removeEventListener('change', l);
}

/** Tracks the OS light/dark preference, re-rendering on a flip. */
export function usePrefersDark(): boolean {
  return useSyncExternalStore(subscribeDark, prefersDark);
}

/** The theme actually on screen for the current choice. */
export function useActiveTheme(): ThemeId {
  return resolveTheme(useThemeChoice(), usePrefersDark());
}
