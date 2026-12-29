import { skipToken, useMutation, useQuery, useQueryClient, keepPreviousData } from '@tanstack/react-query';
import type { QueryClient } from '@tanstack/react-query';
import { commands } from './bindings';
import type {
  Diagnosis_Serialize,
  DiagnoseProgress,
  IncidentRow_Serialize,
  LayerRow_Serialize,
  MonitorHealth,
  NetworkChanged_Serialize,
  Overview_Serialize,
  Profile,
  Range,
  Status_Serialize,
  StoreHealth,
  TickSummary,
} from './bindings';

// The bindings split types that hold an Option into _Serialize and _Deserialize
// halves. The UI reads values the backend sends, so it uses the Serialize half.
export type Overview = Overview_Serialize;
export type LayerRow = LayerRow_Serialize;
export type IncidentRow = IncidentRow_Serialize;
export type Diagnosis = Diagnosis_Serialize;
export type { DiagnoseProgress, Profile, Range, StoreHealth, MonitorHealth, TickSummary };

/** What the UI knows about the current network (the `network-changed` payload). */
export type Network = NetworkChanged_Serialize;
/** The `get_status` snapshot. */
export type Status = Status_Serialize;

export const KEYS = {
  overview: (range: Range) => ['overview', range] as const,
  monitor: ['monitor-health'] as const,
  store: ['store-health'] as const,
  network: ['network'] as const,
  tick: ['tick'] as const,
  /** Where a corrupt database was kept at startup; `null` once dismissed. */
  recovered: ['store-recovered'] as const,
  incidents: (limit: number) => ['incidents', limit] as const,
  diagnosis: (id: number) => ['diagnosis', id] as const,
  /** The latest right-now test result. */
  diagnosisNow: ['diagnosis', 'now'] as const,
  /** Progress of a running test; `null` once it ends. */
  diagnoseProgress: ['diagnose-progress'] as const,
  /** The `get_settings` read (`getSettings` below). */
  settings: ['settings'] as const,
};

/** The cached current network's id; `null` when there is none or none is known yet. */
export const currentNetworkId = (qc: QueryClient): string | null =>
  qc.getQueryData<Network>(KEYS.network)?.network_id ?? null;

const NO_NETWORK = 'No network yet';
/** How the screens word `NO_NETWORK`. */
export const NO_NETWORK_TEXT = 'No network yet. Connect and try again.';

/** This PC's current offset from UTC in minutes east, as the backend takes it. */
export const localTzOffsetMin = (): number => -new Date().getTimezoneOffset();

/** The message of whatever a command rejected with (Tauri rejects with a plain string). */
export const errorText = (e: unknown): string => (e instanceof Error ? e.message : String(e));

/** Runs `fn`, answering `fallback` when there is no network yet (a normal state); other errors are rethrown. */
export async function noNetworkAs<T>(fallback: T, fn: () => Promise<T>): Promise<T> {
  try {
    return await fn();
  } catch (e) {
    if (errorText(e) === NO_NETWORK) return fallback;
    throw e;
  }
}

function useOverviewQuery(range: Range) {
  return useQuery({
    queryKey: KEYS.overview(range),
    // `null` means the monitor has not reported a network yet.
    queryFn: () => noNetworkAs<Overview | null>(null, () => commands.getOverview(range)),
    placeholderData: keepPreviousData,
  });
}

/**
 * The overview for `range`. Long histories are refetched once a minute, so on
 * those the live parts (state, current reading, incidents) come from the hour
 * view, which every tick refetches.
 */
export function useOverview(range: Range) {
  const history = useOverviewQuery(range);
  const live = useOverviewQuery('H1');
  return {
    data: withLive(history.data, live.data),
    isError: history.isError,
    /** When the live parts were read. */
    liveAt: live.dataUpdatedAt,
    /** When the history was read. */
    historyAt: history.dataUpdatedAt,
  };
}

function withLive(history: Overview | null | undefined, live: Overview | null | undefined) {
  if (!history || !live || history === live || history.network_id !== live.network_id) return history;
  const layers = history.layers.map((h) => {
    const l = live.layers.find((x) => x.layer === h.layer);
    return l ? { ...h, state: l.state, now: l.now } : h;
  });
  return { ...live, layers };
}

/** Values fed by events and seeded from `get_status`; they never fetch themselves. */
export function useFed<T>(key: readonly unknown[]): T | undefined {
  return useQuery<T>({ queryKey: key, queryFn: skipToken }).data;
}

export const useMonitorHealth = () => useFed<MonitorHealth>(KEYS.monitor);
export const useStoreHealth = () => useFed<StoreHealth>(KEYS.store);
export const useNetwork = () => useFed<Network>(KEYS.network);
/** The current network's id; `null` when there is none or none is known yet. */
export const useNetworkId = (): string | null => useNetwork()?.network_id ?? null;
export const useLatestTick = () => useFed<TickSummary>(KEYS.tick);
export const useRecoveredFrom = () => useFed<string | null>(KEYS.recovered);

const RECOVERY_DISMISSED_KEY = 'netscope.recovery-dismissed';

/** `path` unless its notice was dismissed. The backend reports it to every window it builds. */
export function undismissedRecovery(path: string | null): string | null {
  try {
    return path !== null && localStorage.getItem(RECOVERY_DISMISSED_KEY) === path ? null : path;
  } catch {
    return path;
  }
}

/** Hides the recovery notice, also for windows built later. */
export function dismissRecovery(qc: QueryClient, path: string): void {
  qc.setQueryData(KEYS.recovered, null);
  try {
    localStorage.setItem(RECOVERY_DISMISSED_KEY, path);
  } catch {
    /* storage unavailable: hidden for this window only */
  }
}

export function useSetProfile() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ networkId, profile }: { networkId: string; profile: Profile }) =>
      commands.setNetworkProfile(networkId, profile),
    onSuccess: (_, { networkId, profile }) => {
      qc.setQueryData<Network>(KEYS.network, (n) => (n && n.network_id === networkId ? { ...n, profile } : n));
      void qc.invalidateQueries({ queryKey: ['overview'] });
    },
  });
}

export function useIncidents(limit: number) {
  return useQuery({
    queryKey: KEYS.incidents(limit),
    queryFn: () => noNetworkAs<IncidentRow[]>([], () => commands.listIncidents(limit)),
  });
}

/** A stored incident's diagnosis; idle while no incident is picked. */
export function useIncidentDiagnosis(id: number | null) {
  return useQuery({
    queryKey: KEYS.diagnosis(id ?? -1),
    queryFn: id === null ? skipToken : () => commands.getIncidentDiagnosis(id),
  });
}

/** The latest right-now result; filled by `useRunDiagnosis`, never fetched. */
export const useDiagnosisNow = () => useFed<Diagnosis>(KEYS.diagnosisNow);
export const useDiagnoseProgress = () => useFed<DiagnoseProgress | null>(KEYS.diagnoseProgress);

export function useRunDiagnosis() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => commands.runDiagnosis(),
    // The backend keeps running across a network switch; its result then describes the old network.
    onMutate: () => currentNetworkId(qc),
    onSuccess: (d, _, startedOn) => {
      if (currentNetworkId(qc) === startedOn) qc.setQueryData(KEYS.diagnosisNow, d);
    },
    onSettled: () => qc.setQueryData(KEYS.diagnoseProgress, null),
  });
}

export const getSettings = () => commands.getSettings();
export const getStatus = () => commands.getStatus();
