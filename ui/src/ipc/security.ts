import { useEffect, useRef } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { commands } from './bindings';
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

/** The Security screen's view. Runs a check once on mount when the stored one is missing or stale. */
export function useSecurity() {
  const query = useSecurityView();
  const run = useRunSecurityCheck();
  const started = useRef(false);
  const stale = query.data?.stale;
  useEffect(() => {
    if (!stale || started.current) return;
    started.current = true;
    run.mutate();
  }, [stale]);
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
