import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { commands } from './bindings';
import type { DeviceList_Serialize, DeviceRow_Serialize, ScanProgress, ScanReport_Serialize, SweepScope } from './bindings';
import { noNetworkAs, useFed } from './client';

export type DeviceList = DeviceList_Serialize;
export type DeviceRow = DeviceRow_Serialize;
export type ScanReport = ScanReport_Serialize;
export type { ScanProgress, SweepScope };

export const DEVICE_KEYS = {
  list: ['devices'] as const,
  /** The latest scan's result; filled by `useScanDevices`, never fetched. */
  scanResult: ['device-scan-result'] as const,
  /** Progress of a running scan; `null` once it ends. */
  scanProgress: ['device-scan-progress'] as const,
};

/** The current network's devices; `null` when there is no network yet. */
export function useDevices() {
  return useQuery({
    queryKey: DEVICE_KEYS.list,
    queryFn: () => noNetworkAs<DeviceList | null>(null, () => commands.listDevices()),
  });
}

export const useScanProgress = () => useFed<ScanProgress | null>(DEVICE_KEYS.scanProgress);

export function useScanDevices() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (scope: SweepScope) => commands.scanDevices(scope),
    // Progress left over from a background sweep is not this scan's.
    onMutate: () => qc.setQueryData(DEVICE_KEYS.scanProgress, null),
    // The list itself is refreshed by the `devices-changed` events the scan sends.
    onSuccess: (report) => qc.setQueryData(DEVICE_KEYS.scanResult, report),
    // A scan with nothing to identify sends no Identify progress, so the end of the command is the end of the scan.
    onSettled: () => qc.setQueryData(DEVICE_KEYS.scanProgress, null),
  });
}

/** A mutation on one device (or a pair) that leaves the list stale. */
function useDeviceWrite<V>(fn: (v: V) => Promise<unknown>) {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: fn,
    onSuccess: () => qc.invalidateQueries({ queryKey: DEVICE_KEYS.list }),
  });
}

export const useIdentifyDevice = () => useDeviceWrite((mac: string) => commands.identifyDevice(mac));
export const useRenameDevice = () =>
  useDeviceWrite(({ mac, name }: { mac: string; name: string | null }) => commands.renameDevice(mac, name));
export const useSetDeviceKnown = () =>
  useDeviceWrite(({ mac, known }: { mac: string; known: boolean }) => commands.setDeviceKnown(mac, known));
export const useMergeDevices = () =>
  useDeviceWrite(({ macA, macB }: { macA: string; macB: string }) => commands.mergeDevices(macA, macB));
