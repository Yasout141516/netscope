import type { Query, QueryClient, QueryKey } from '@tanstack/react-query';
import { events } from './bindings';
import { getStatus, KEYS, undismissedRecovery } from './client';
import type { Network, Range } from './client';
import { DEVICE_KEYS } from './devices';
import { HISTORY_KEYS } from './history';
import { REPORT_KEYS } from './reports';
import { SECURITY_BADGE_KEY, SECURITY_KEY, SECURITY_MUTATION_KEY } from './security';
import { WIFI_KEYS } from './wifi';

const OVERVIEW = ['overview'] as const;

/** How often ticks refresh the 24 h and 7 d histories; a tick barely moves them. */
const LONG_REFRESH_MS = 60_000;

/** Whether a tick should refetch this overview query. The live hour always is. */
const dueOnTick = (q: Query): boolean => {
  const range = q.queryKey[1] as Range;
  // No data yet, or a failed read (what is kept may be another network's):
  // keep trying on every tick.
  if (range === 'H1' || q.state.data == null || q.state.status === 'error') return true;
  // `abs`: a clock set back must not freeze the history.
  return Math.abs(Date.now() - q.state.dataUpdatedAt) >= LONG_REFRESH_MS;
};

/** Keeps the TanStack cache current from backend events. Returns the unsubscribe. */
export function startIpcSync(qc: QueryClient): () => void {
  // While the window is hidden (in the tray) ticks and incidents refetch
  // nothing; what they missed is refetched once when the window shows again.
  const missed = new Map<string, QueryKey>();
  const refresh = (queryKey: QueryKey, predicate?: (q: Query) => boolean) => {
    if (document.visibilityState === 'hidden') {
      missed.set(JSON.stringify(queryKey), queryKey);
      return;
    }
    void qc.invalidateQueries({ queryKey, predicate });
  };
  const onVisibility = () => {
    if (document.visibilityState === 'hidden') return;
    const keys = [...missed.values()];
    missed.clear();
    for (const queryKey of keys) void qc.invalidateQueries({ queryKey }, { cancelRefetch: false });
  };
  document.addEventListener('visibilitychange', onVisibility);

  const subs = [
    events.monitorTick.listen((e) => {
      qc.setQueryData(KEYS.tick, e.payload);
      refresh(OVERVIEW, dueOnTick);
    }),
    events.monitorHealth.listen((e) => qc.setQueryData(KEYS.monitor, e.payload)),
    events.storeHealth.listen((e) => qc.setQueryData(KEYS.store, e.payload)),
    events.networkChanged.listen((e) => {
      const next = e.payload.network_id ?? null;
      const prev = qc.getQueryData<Network>(KEYS.network);
      // With no network cached yet, only a leftover verdict can be stale.
      if (prev ? prev.network_id !== next : qc.getQueryData(KEYS.diagnosisNow) !== undefined) {
        // Incidents and the live verdict belong to the old network.
        void qc.invalidateQueries({ queryKey: ['incidents'] });
        qc.removeQueries({ queryKey: ['diagnosis'] });
        qc.setQueryData(KEYS.diagnoseProgress, null);
        // Other networks' security views and badges aren't kept in memory.
        const elsewhere = { predicate: (q: { queryKey: readonly unknown[] }) => q.queryKey[1] !== next };
        qc.removeQueries({ queryKey: SECURITY_KEY, ...elsewhere });
        qc.removeQueries({ queryKey: SECURITY_BADGE_KEY, ...elsewhere });
      }
      qc.setQueryData<Network>(KEYS.network, { ...e.payload, network_id: next });
      void qc.invalidateQueries({ queryKey: DEVICE_KEYS.list });
      void qc.invalidateQueries({ queryKey: WIFI_KEYS.view });
      // The profile may have changed: Home or not decides both.
      void qc.invalidateQueries({ queryKey: SECURITY_KEY });
      void qc.invalidateQueries({ queryKey: SECURITY_BADGE_KEY });
      // The week and the reports are keyed by network: the new network's are read fresh.
      refresh(OVERVIEW);
    }),
    events.incident.listen(() => {
      refresh(OVERVIEW);
      refresh(['incidents']);
      refresh(HISTORY_KEYS.week);
      refresh(REPORT_KEYS.ispAll);
    }),
    events.diagnoseProgress.listen((e) => qc.setQueryData(KEYS.diagnoseProgress, e.payload)),
    events.devicesChanged.listen(() => {
      void qc.invalidateQueries({ queryKey: DEVICE_KEYS.list });
      void qc.invalidateQueries({ queryKey: REPORT_KEYS.inventoryAll });
      // A scan's end (and a rename) changes what the security view lists. A
      // check runs a scan of its own, and its reply brings the new view.
      if (qc.isMutating({ mutationKey: SECURITY_MUTATION_KEY }) === 0) {
        void qc.invalidateQueries({ queryKey: SECURITY_KEY });
      }
    }),
    events.deviceScan.listen((e) => qc.setQueryData(DEVICE_KEYS.scanProgress, e.payload)),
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
      seed(KEYS.recovered, undismissedRecovery(s.recovered_from ?? null));
    })
    .catch((e) => console.warn('could not read status', e));

  return () => {
    live = false;
    document.removeEventListener('visibilitychange', onVisibility);
    subs.forEach((p) => void p.then((unlisten) => unlisten()));
  };
}
