import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { commands } from './bindings';
import type { DeviceList_Serialize, ExportOutcome, IspReport_Serialize, Profile, ReportPeriod, Settings } from './bindings';
import { KEYS, localTzOffsetMin, noNetworkAs, useNetwork } from './client';

export type IspReport = IspReport_Serialize;
export type Inventory = DeviceList_Serialize;
export type { ExportOutcome, ReportPeriod };

/**
 * Both reports are keyed by network, so a network change never shows the old network's
 * report and needs no invalidation. Events invalidate the `*All` prefixes.
 */
export const REPORT_KEYS = {
  ispAll: ['report', 'isp'] as const,
  isp: (period: ReportPeriod, networkId: string | null) => ['report', 'isp', period, networkId] as const,
  inventoryAll: ['report', 'inventory'] as const,
  /** The profile too: the inventory is only given on Home networks. */
  inventory: (networkId: string | null, profile: Profile | null) => ['report', 'inventory', networkId, profile] as const,
};

/** Events keep the reports current, so they are not refetched on focus or remount within a minute. */
const REPORT_QUERY = { staleTime: 60_000, refetchOnWindowFocus: false } as const;

/** The refusal Rust sends for the inventory off Home networks. */
export const INVENTORY_NOT_HOME = "Inventory is available on networks you've marked as home.";

/** The ISP complaint for `period`; `null` while there is no network yet. */
export function useIspReport(period: ReportPeriod) {
  const networkId = useNetwork()?.network_id ?? null;
  return useQuery({
    queryKey: REPORT_KEYS.isp(period, networkId),
    queryFn: () => noNetworkAs<IspReport | null>(null, () => commands.getIspReport({ period, tz_offset_min: localTzOffsetMin() })),
    ...REPORT_QUERY,
  });
}

/** The device list as the inventory prints it; rejects off Home networks. */
export function useInventory() {
  const network = useNetwork();
  return useQuery({
    queryKey: REPORT_KEYS.inventory(network?.network_id ?? null, network?.profile ?? null),
    queryFn: () => noNetworkAs<Inventory | null>(null, () => commands.getInventory()),
    ...REPORT_QUERY,
  });
}

export function useSettings() {
  return useQuery({ queryKey: KEYS.settings, queryFn: () => commands.getSettings() });
}

/** Saves the provider's name; the cleaned value comes back and the reports are rebuilt with it. */
export function useSetIspName() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (name: string) => commands.setIspName(name),
    onSuccess: (clean) => {
      qc.setQueryData<Settings>(KEYS.settings, (s) => (s ? { ...s, isp_name: clean } : s));
      return qc.invalidateQueries({ queryKey: REPORT_KEYS.ispAll });
    },
  });
}

export const useExportIspPdf = () =>
  useMutation({ mutationFn: (period: ReportPeriod) => commands.exportIspPdf({ period, tz_offset_min: localTzOffsetMin() }) });
export const useExportInventoryPdf = () => useMutation({ mutationFn: () => commands.exportInventoryPdf() });
export const useExportInventoryCsv = () => useMutation({ mutationFn: () => commands.exportInventoryCsv(localTzOffsetMin()) });
