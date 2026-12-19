import { useEffect } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { commands } from './bindings';
import type { BandView_Serialize, NetworkGroup_Serialize, WifiView_Serialize } from './bindings';

export type WifiView = WifiView_Serialize;
export type NetworkGroup = NetworkGroup_Serialize;
export type BandView = BandView_Serialize;

export const WIFI_KEYS = { view: ['wifi'] as const };

/** The Wi-Fi view; refetched every 5 s while the window is visible. */
export function useWifi() {
  return useQuery({
    queryKey: WIFI_KEYS.view,
    queryFn: () => commands.getWifi(),
    refetchInterval: () => (document.visibilityState === 'hidden' ? false : 5000),
  });
}

export function useScanWifi() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => commands.scanWifi(),
    onSuccess: (view) => qc.setQueryData(WIFI_KEYS.view, view),
  });
}

export const useOpenLocationSettings = () => useMutation({ mutationFn: () => commands.openLocationSettings() });

/** While `active`, coming back to the window re-reads the view (the user may have turned Location on). */
export function useLocationRecheck(active: boolean) {
  const qc = useQueryClient();
  useEffect(() => {
    if (!active) return;
    const recheck = () => void qc.invalidateQueries({ queryKey: WIFI_KEYS.view });
    const onVisible = () => document.visibilityState === 'visible' && recheck();
    window.addEventListener('focus', recheck);
    document.addEventListener('visibilitychange', onVisible);
    return () => {
      window.removeEventListener('focus', recheck);
      document.removeEventListener('visibilitychange', onVisible);
    };
  }, [active, qc]);
}
