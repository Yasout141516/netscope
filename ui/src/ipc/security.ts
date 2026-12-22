import { useEffect, useRef } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { commands } from './bindings';
import { useNetwork } from './client';
import type { ExposureRow_Serialize, FindingKind, FindingStatus, FindingView, SecurityView_Serialize } from './bindings';

export type SecurityView = SecurityView_Serialize;
export type ExposureRow = ExposureRow_Serialize;
export type { FindingKind, FindingStatus, FindingView };

export const SECURITY_KEY = ['security'] as const;

/** The stored view only; never starts a check. The sidebar badge reads this. */
export const useSecurityView = () => useQuery({ queryKey: SECURITY_KEY, queryFn: () => commands.getSecurity() });

export function useRunSecurityCheck() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: () => commands.runSecurityCheck(),
    onSuccess: (view) => qc.setQueryData(SECURITY_KEY, view),
  });
}

/** The Security screen's view. Runs a check once per network, on mount, when the stored one is missing or stale. */
export function useSecurity() {
  const query = useSecurityView();
  const run = useRunSecurityCheck();
  const networkId = useNetwork()?.network_id ?? null;
  // The network a check was last started for; `undefined` before any.
  const startedFor = useRef<string | null | undefined>(undefined);
  const stale = query.data?.stale;
  const { mutate } = run;
  useEffect(() => {
    if (!stale || startedFor.current === networkId) return;
    startedFor.current = networkId;
    mutate();
  }, [stale, networkId, mutate]);
  return { query, run };
}

export function useSetFindingStatus() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: ({ kind, target, status }: { kind: FindingKind; target: string; status: FindingStatus }) =>
      commands.setFindingStatus(kind, target, status),
    onSuccess: (view) => qc.setQueryData(SECURITY_KEY, view),
  });
}

export const useOpenRouterPage = () => useMutation({ mutationFn: () => commands.openRouterPage() });
