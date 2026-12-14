import { useEffect, useState } from 'react';
import type { ReactNode } from 'react';
import { BrowserRouter, MemoryRouter } from 'react-router-dom';
import { QueryClient, QueryClientProvider, useQueryClient } from '@tanstack/react-query';
import { Sidebar } from './components/Sidebar';
import { StatusBar } from './components/StatusBar';
import { TitleBar } from './components/TitleBar';
import { getSettings, useLatestTick, useMonitorHealth, useNetwork, useStoreHealth } from './ipc/client';
import { startIpcSync } from './ipc/events';
import { AppRoutes } from './routes';
import { fromBackendTheme, setThemeChoice, syncTheme } from './theme/theme';
import styles from './App.module.css';

/** `initialPath` swaps the browser router for an in-memory one (tests, previews). */
export function App({ initialPath }: { initialPath?: string }) {
  // Retries would only delay the next tick, which refetches anyway.
  const [queryClient] = useState(() => new QueryClient({ defaultOptions: { queries: { retry: false } } }));
  return (
    <QueryClientProvider client={queryClient}>
      <Router initialPath={initialPath}>
        <Shell />
      </Router>
    </QueryClientProvider>
  );
}

function Router({ initialPath, children }: { initialPath?: string; children: ReactNode }) {
  if (initialPath) return <MemoryRouter initialEntries={[initialPath]}>{children}</MemoryRouter>;
  return <BrowserRouter>{children}</BrowserRouter>;
}

function Shell() {
  const qc = useQueryClient();
  const monitor = useMonitorHealth();
  const store = useStoreHealth();
  const tick = useLatestTick();
  const network = useNetwork();
  // The last tick's values only describe now while the monitor runs on a network.
  const current = monitor === 'Running' && network?.network_id !== null;

  useEffect(() => startIpcSync(qc), [qc]);

  // Settings are the source of truth for the theme; localStorage only avoids a flash.
  useEffect(() => {
    let live = true;
    getSettings()
      .then((s) => live && setThemeChoice(fromBackendTheme(s.theme), { persist: false }))
      .catch((e) => console.warn('could not read settings', e));
    return () => {
      live = false;
    };
  }, []);

  // Windows flipping between light and dark matters under Follow Windows.
  useEffect(() => {
    if (typeof window.matchMedia !== 'function') return;
    const mq = window.matchMedia('(prefers-color-scheme: dark)');
    mq.addEventListener('change', syncTheme);
    return () => mq.removeEventListener('change', syncTheme);
  }, []);

  return (
    <div className={styles.shell}>
      <TitleBar />
      <div className={styles.body}>
        <Sidebar />
        <main className={styles.main}>
          <AppRoutes />
        </main>
      </div>
      <StatusBar
        health={monitor ?? { Paused: { reason: 'starting' } }}
        store={store ?? 'Ok'}
        values={current ? { rtr: tick?.values.Router, net: tick?.values.Internet, dns: tick?.values.Dns } : {}}
      />
    </div>
  );
}
