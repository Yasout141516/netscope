import { useEffect, useRef } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { commands } from './bindings';
import { useNetwork } from './client';
import type { ExposureRow_Serialize, FindingKind, FindingStatus, FindingView, SecurityView_Serialize } from './bindings';

export type SecurityView = SecurityView_Serialize;
export type ExposureRow = ExposureRow_Serialize;
export type { FindingKind, FindingStatus, FindingView };

/** Every network's view; invalidate this to re-read whichever is shown. */
export const SECURITY_KEY = ['security'] as const;
/** One network's view. Keyed by network so a reply that lands after a network change stays with its own network. */
export const securityKey = (networkId: string | null) => [...SECURITY_KEY, networkId] as const;

const useNetworkId = () => useNetwork()?.network_id ?? null;

/** The stored view only; never starts a check. The sidebar badge reads this. */
export function useSecurityView() {
  const networkId = useNetworkId();
  return useQuery({ queryKey: securityKey(networkId), queryFn: () => commands.getSecurity() });
}

/** Mutation options that put the reply into the view of the network the request was sent on. */
function useReplyToItsNetwork() {
  const qc = useQueryClient();
  const networkId = useNetworkId();
  return {
    // Read when the request starts, not when the reply lands.
    onMutate: () => securityKey(networkId),
    onSuccess: (view: SecurityView, _: unknown, key: ReturnType<typeof securityKey> | undefined) => {
      if (key) qc.setQueryData(key, view);
    },
  };
}

export function useRunSecurityCheck() {
  return useMutation({ mutationFn: () => commands.runSecurityCheck(), ...useReplyToItsNetwork() });
}

/** The Security screen's view. Runs a check once per network, on mount, when the stored one is missing or stale. */
export function useSecurity() {
  const query = useSecurityView();
  const run = useRunSecurityCheck();
  const networkId = useNetworkId();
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
  return useMutation({
    mutationFn: ({ kind, target, status }: { kind: FindingKind; target: string; status: FindingStatus }) =>
      commands.setFindingStatus(kind, target, status),
    ...useReplyToItsNetwork(),
  });
}

export const useOpenRouterPage = () => useMutation({ mutationFn: () => commands.openRouterPage() });
