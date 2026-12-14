import '@testing-library/jest-dom/vitest';
import { cleanup } from '@testing-library/react';
import { afterEach, beforeEach, vi } from 'vitest';
import { resetTauriMock } from './tauriMock';

// Every test talks to a fake backend; no test reaches the real Tauri bridge.
// The generated bindings pass a third `options` argument (undefined); dropping it
// lets tests assert on `(command, args)` alone.
vi.mock('@tauri-apps/api/core', async () => {
  const { invoke } = await import('./tauriMock');
  return { invoke: (cmd: string, args?: Record<string, unknown>) => invoke(cmd, args) };
});
vi.mock('@tauri-apps/api/event', async () => {
  const { listen } = await import('./tauriMock');
  return { listen, once: listen, emit: vi.fn(), emitTo: vi.fn() };
});

beforeEach(resetTauriMock);

afterEach(() => {
  cleanup();
  localStorage.clear();
});
