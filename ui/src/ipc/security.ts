import { useEffect, useRef } from 'react';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { commands } from './bindings';
import { useNetworkId } from './client';
import type { ExposureRow_Serialize, FindingKind, FindingStatus, FindingView, SecurityView_Serialize } from './bindings';

export type SecurityView = SecurityView_Serialize;
export type ExposureRow = ExposureRow_Serialize;
export type { FindingKind, FindingStatus, FindingView };

/** Every network's view; invalidate this to re-read whichever is shown. */
export const SECURITY_KEY = ['security'] as const;
/** One network's view. Keyed by network so a reply that lands after a network change stays with its own network. */
export const securityKey = (networkId: string | null) => [...SECURITY_KEY, networkId] as const;
/** Every network's badge count. */
export const SECURITY_BADGE_KEY = ['security-badge'] as const;
const badgeKey = (networkId: string | null) => [...SECURITY_BADGE_KEY, networkId] as const;
/** Tags the check and the marks, so the device scan a check runs doesn't re-read the view under it. */
export const SECURITY_MUTATION_KEY = ['security'] as const;

/** The stored view only; never starts a check. Not read until there is a network. */
export function useSecurityView() {
  const networkId = useNetworkId();
  return useQuery({ queryKey: securityKey(networkId), queryFn: () => commands.getSecurity(), enabled: networkId !== null });
}

/**
 * The sidebar badge: the open Review count, a read with no device list or copy. 0 off a Home network.
 * Checks, marks and network changes update it, so focus and device scans don't re-read it.
 */
export function useSecurityBadge() {
  const networkId = useNetworkId();
  return useQuery({
    queryKey: badgeKey(networkId),
    queryFn: () => commands.getSecurityBadge(),
    enabled: networkId !== null,
    staleTime: 60_000,
    refetchOnWindowFocus: false,
  });
}

/** Mutation options that put the reply, and its badge count, with the network the request was sent on. */
function useReplyToItsNetwork() {
  const qc = useQueryClient();
  const networkId = useNetworkId();
  return {
    mutationKey: SECURITY_MUTATION_KEY,
    // Read when the request starts, not when the reply lands.
    onMutate: () => ({ networkId }),
    onSuccess: (view: SecurityView, _: unknown, sent: { networkId: string | null } | undefined) => {
      if (!sent) return;
      qc.setQueryData(securityKey(sent.networkId), view);
      qc.setQueryData(badgeKey(sent.networkId), view.open_review);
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
