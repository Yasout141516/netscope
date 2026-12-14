import type { QueryClient } from '@tanstack/react-query';
import { events } from './bindings';
import { getStatus, KEYS } from './client';
import type { Network } from './client';

/** Keeps the TanStack cache current from backend events. Returns the unsubscribe. */
export function startIpcSync(qc: QueryClient): () => void {
  const subs = [
    events.monitorTick.listen((e) => {
      qc.setQueryData(KEYS.tick, e.payload);
      void qc.invalidateQueries({ queryKey: ['overview'] });
    }),
    events.monitorHealth.listen((e) => qc.setQueryData(KEYS.monitor, e.payload)),
    events.storeHealth.listen((e) => qc.setQueryData(KEYS.store, e.payload)),
    events.networkChanged.listen((e) => {
      qc.setQueryData<Network>(KEYS.network, { ...e.payload, network_id: e.payload.network_id ?? null });
      void qc.invalidateQueries({ queryKey: ['overview'] });
    }),
    events.incident.listen(() => void qc.invalidateQueries({ queryKey: ['overview'] })),
  ];

  // Events sent while the window was loading are gone, so ask for a snapshot.
  // An event that arrives first is newer than the snapshot and wins.
  let live = true;
  const seed = (key: readonly unknown[], value: unknown) => {
    if (live && qc.getQueryData(key) === undefined) qc.setQueryData(key, value);
  };
  getStatus()
    .then((s) => {
      seed(KEYS.monitor, s.monitor);
      seed(KEYS.store, s.store);
      if (s.network) seed(KEYS.network, s.network);
    })
    .catch((e) => console.warn('could not read status', e));

  return () => {
    live = false;
    subs.forEach((p) => void p.then((unlisten) => unlisten()));
  };
}
