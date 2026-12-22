import { useQuery } from '@tanstack/react-query';
import { commands } from './bindings';
import type { MonitorWeek_Serialize } from './bindings';
import { localTzOffsetMin, noNetworkAs, useNetwork } from './client';

export type MonitorWeek = MonitorWeek_Serialize;

export const HISTORY_KEYS = { week: ['monitor-week'] as const };

/** Local midnight six days before `now`, so the grid's last row is today. */
export function weekStart(now = new Date()): number {
  const d = new Date(now);
  d.setHours(0, 0, 0, 0);
  d.setDate(d.getDate() - 6);
  return d.getTime();
}

/** The week behind the Monitor screen; `null` while the monitor has not reported a network. Incident events refetch it at once; it is also refetched every five minutes while visible, so the hours move on. */
export function useMonitorWeek() {
  const networkId = useNetwork()?.network_id ?? null;
  return useQuery({
    queryKey: [...HISTORY_KEYS.week, networkId],
    queryFn: () =>
      noNetworkAs<MonitorWeek | null>(null, () => commands.getMonitorWeek(weekStart(), localTzOffsetMin())),
    refetchInterval: () => (document.visibilityState === 'hidden' ? false : 300_000),
  });
}
