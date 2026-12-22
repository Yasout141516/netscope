import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { commands } from './bindings';
import type { DeviceList_Serialize, ExportOutcome, IspReport_Serialize, ReportPeriod, Settings } from './bindings';
import { noNetworkAs, useNetwork } from './client';

export type IspReport = IspReport_Serialize;
export type Inventory = DeviceList_Serialize;
export type { ExportOutcome, ReportPeriod };

export const REPORT_KEYS = {
  /** Everything a report is built from; events invalidate this prefix. */
  all: ['report'] as const,
  /** Keyed by network, so a network change never shows the old network's report. */
  isp: (period: ReportPeriod, networkId: string | null) => ['report', 'isp', period, networkId] as const,
  inventory: ['report', 'inventory'] as const,
  settings: ['settings'] as const,
};

/** The refusal Rust sends for the inventory off Home networks. */
export const INVENTORY_NOT_HOME = "Inventory is available on networks you've marked as home.";

const tzOffsetMin = () => -new Date().getTimezoneOffset();

/** The ISP complaint for `period`; `null` while there is no network yet. */
export function useIspReport(period: ReportPeriod) {
  const networkId = useNetwork()?.network_id ?? null;
  return useQuery({
    queryKey: REPORT_KEYS.isp(period, networkId),
    queryFn: () => noNetworkAs<IspReport | null>(null, () => commands.getIspReport({ period, tz_offset_min: tzOffsetMin() })),
  });
}

/** The device list as the inventory prints it; rejects off Home networks. */
export function useInventory() {
  return useQuery({
    queryKey: REPORT_KEYS.inventory,
    queryFn: () => noNetworkAs<Inventory | null>(null, () => commands.getInventory()),
  });
}

export function useSettings() {
  return useQuery({ queryKey: REPORT_KEYS.settings, queryFn: () => commands.getSettings() });
}

/** Saves the provider's name; the cleaned value comes back and the reports are rebuilt with it. */
export function useSetIspName() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (name: string) => commands.setIspName(name),
    onSuccess: (clean) => {
      qc.setQueryData<Settings>(REPORT_KEYS.settings, (s) => (s ? { ...s, isp_name: clean } : s));
      return qc.invalidateQueries({ queryKey: REPORT_KEYS.all });
    },
  });
}

export const useExportIspPdf = () =>
  useMutation({ mutationFn: (period: ReportPeriod) => commands.exportIspPdf({ period, tz_offset_min: tzOffsetMin() }) });
export const useExportInventoryPdf = () => useMutation({ mutationFn: () => commands.exportInventoryPdf() });
export const useExportInventoryCsv = () => useMutation({ mutationFn: () => commands.exportInventoryCsv(tzOffsetMin()) });
