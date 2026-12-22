import { useEffect, useImperativeHandle, useRef, useState } from 'react';
import type { FormEvent, Ref } from 'react';
import { useQueryClient } from '@tanstack/react-query';
import { Banner } from '../components/Banner';
import { Button } from '../components/Button';
import { Inspector } from '../components/Inspector';
import { Kbd } from '../components/Kbd';
import { Segmented } from '../components/Segmented';
import { useHotkeys } from '../components/useHotkeys';
import { errorText, localTzOffsetMin, NO_NETWORK_TEXT, useNetwork } from '../ipc/client';
import {
  INVENTORY_NOT_HOME,
  REPORT_KEYS,
  useExportInventoryCsv,
  useExportInventoryPdf,
  useExportIspPdf,
  useInventory,
  useIspReport,
  useSetIspName,
  useSettings,
} from '../ipc/reports';
import type { ExportOutcome, IspReport as IspReportData, ReportPeriod } from '../ipc/reports';
import { InventoryReport } from '../report/InventoryReport';
import { IspReport } from '../report/IspReport';
import { reportDate, reportDay } from '../report/format';
import { deviceCount, FALLBACK_TEXT, incidentCount, leftOutLine } from './reportsFormat';
import styles from './Reports.module.css';

type Kind = 'isp' | 'inventory';
type Notice = { tone: 'info' | 'bad'; text: string } | null;
/** Lets an export or copy wait for a provider name that is still being saved. */
type ProviderHandle = { settle: () => Promise<void> };

const PERIODS: { value: ReportPeriod; label: string }[] = [
  { value: 'Days7', label: 'Last 7 days' },
  { value: 'Days30', label: 'Last 30 days' },
];
const COPIED_MS = 3000;

export function Reports() {
  const network = useNetwork();
  const [kind, setKind] = useState<Kind>('isp');
  const [period, setPeriod] = useState<ReportPeriod>('Days7');
  const [notice, setNotice] = useState<Notice>(null);
  const [copied, setCopied] = useState(false);
  const copyTimer = useRef<number | undefined>(undefined);
  useEffect(() => () => window.clearTimeout(copyTimer.current), []);

  const qc = useQueryClient();
  const provider = useRef<ProviderHandle>(null);
  /** Saves a provider name not yet saved and waits for any save in flight, and for the reports it rebuilds. */
  const settleProvider = () => provider.current?.settle() ?? Promise.resolve();

  const isp = useIspReport(period);
  const inventory = useInventory();
  const exportIsp = useExportIspPdf();
  const exportInvPdf = useExportInventoryPdf();
  const exportInvCsv = useExportInventoryCsv();
  const busy = exportIsp.isPending || exportInvPdf.isPending || exportInvCsv.isPending;

  const report = isp.data ?? null;
  const list = inventory.data ?? null;
  const active = kind === 'isp' ? isp : inventory;
  const notHome = inventory.isError && errorText(inventory.error) === INVENTORY_NOT_HOME;
  const devices = list ? list.devices.filter((d) => !d.hidden).length : 0;
  const ready = active.data != null;
  // `busy` only updates on the next render: this stops a second E in the same tick.
  const inFlight = useRef(false);

  const outcome = (o: ExportOutcome) => setNotice(o === 'PrintDialog' ? { tone: 'info', text: FALLBACK_TEXT } : null);
  const failed = (e: unknown) => setNotice({ tone: 'bad', text: errorText(e) });
  const handlers = {
    onSuccess: outcome,
    onError: failed,
    onSettled: () => {
      inFlight.current = false;
    },
  };
  const start = () => {
    if (busy || inFlight.current) return false;
    inFlight.current = true;
    setNotice(null);
    return true;
  };

  const exportPdf = async () => {
    if (!ready || !start()) return;
    if (kind === 'isp') {
      // Rust reads the provider's name from the settings: a name just typed must be saved first.
      await settleProvider();
      exportIsp.mutate(period, handlers);
    } else exportInvPdf.mutate(undefined, handlers);
  };
  const exportCsv = () => {
    if (!list || !start()) return;
    exportInvCsv.mutate(undefined, handlers);
  };
  const copySummary = async () => {
    if (kind !== 'isp' || !report) return;
    await settleProvider();
    // The report rebuilt with a name just saved; the one rendered may predate it.
    const latest = qc.getQueryData<IspReportData | null>(REPORT_KEYS.isp(period, network?.network_id ?? null)) ?? report;
    navigator.clipboard
      .writeText(latest.plain_text)
      .then(() => {
        setNotice(null);
        setCopied(true);
        window.clearTimeout(copyTimer.current);
        copyTimer.current = window.setTimeout(() => setCopied(false), COPIED_MS);
      })
      .catch(() => setNotice({ tone: 'bad', text: "Couldn't copy the summary." }));
  };
  useHotkeys({ e: () => void exportPdf(), c: () => void copySummary() });

  const pick = (k: Kind) => {
    setKind(k);
    setNotice(null);
    setCopied(false);
  };

  return (
    <div className={styles.layout}>
      <div className={styles.content}>
        <h1 className={styles.h1}>Reports</h1>
        <p className={styles.intro}>
          Turn what NetScope recorded into a document you can send. Reports are built on this PC from the monitor's log.
        </p>

        <div className={styles.body}>
          <section className={styles.list} aria-label="Report list">
            <h2 className={styles.h2}>Available reports</h2>
            <div className={styles.items}>
              <button type="button" className={styles.item} aria-pressed={kind === 'isp'} onClick={() => pick('isp')}>
                <span className={styles.itemName}>ISP complaint</span>
                <span className={`${styles.itemSub} mono`}>
                  {report ? incidentCount(report.outages.count + report.slow.count) : isp.isError ? 'Not available' : '\u2026'}
                </span>
              </button>
              <button type="button" className={styles.item} aria-pressed={kind === 'inventory'} onClick={() => pick('inventory')}>
                <span className={styles.itemName}>Network inventory</span>
                <span className={`${styles.itemSub} mono`}>
                  {list ? deviceCount(devices) : notHome ? 'Home networks only' : inventory.isError ? 'Not available' : '\u2026'}
                </span>
              </button>
            </div>
            <p className={styles.hint}>
              The ISP complaint lists every outage and slow period with the measurements. The inventory lists every device on a home network.
            </p>
          </section>

          <section className={styles.preview} aria-label="Report preview">
            <div className={styles.previewHead}>
              <h2 className={styles.h2}>Preview</h2>
              {kind === 'isp' && <Segmented label="Period" options={PERIODS} value={period} onChange={setPeriod} />}
            </div>
            <PreviewBody
              kind={kind}
              report={report}
              list={list}
              label={network?.label ?? 'this network'}
              generatedMs={inventory.dataUpdatedAt}
              error={active.isError ? errorText(active.error) : null}
              loading={active.isPending}
            />
          </section>
        </div>
      </div>

      <div className={styles.inspector}>
        <Inspector title="Inspector">
          <h3 className={styles.name}>{kind === 'isp' ? 'ISP complaint' : 'Network inventory'}</h3>
          <dl className={`${styles.facts} mono`}>
            <dt>period</dt>
            <dd>
              {kind === 'isp' && report
                ? `${reportDay(report.meta.from_ms, report.meta.tz_offset_min)} \u2013 ${reportDay(report.meta.to_ms, report.meta.tz_offset_min)}`
                : kind === 'isp'
                  ? PERIODS.find((p) => p.value === period)!.label
                  : 'Right now'}
            </dd>
            <dt>source</dt>
            <dd>{kind === 'isp' ? "Monitor's log" : 'Device list'}</dd>
            <dt>generated</dt>
            <dd>
              {kind === 'isp' && report
                ? reportDate(report.meta.generated_ms, report.meta.tz_offset_min)
                : kind === 'inventory' && list
                  ? reportDate(inventory.dataUpdatedAt, localTzOffsetMin())
                  : '\u2014'}
            </dd>
          </dl>

          {kind === 'isp' && <ProviderField handle={provider} />}

          <div className={styles.actions}>
            <Button variant="primary" disabled={busy || !ready} onClick={() => void exportPdf()}>
              {busy ? 'Exporting\u2026' : 'Export PDF'} <Kbd>E</Kbd>
            </Button>
            {kind === 'isp' ? (
              <div className={styles.copyRow}>
                <Button disabled={!report} onClick={() => void copySummary()}>
                  Copy summary <Kbd>C</Kbd>
                </Button>
                <span aria-live="polite" className={styles.copied}>
                  {copied ? 'Copied' : ''}
                </span>
              </div>
            ) : (
              <Button disabled={busy || !list} onClick={exportCsv}>
                Export CSV
              </Button>
            )}
          </div>
          {notice && <Banner tone={notice.tone}>{notice.text}</Banner>}

          {kind === 'isp' && report && report.left_out.some((l) => l.count > 0) && (
            <ul className={styles.leftOut}>
              {report.left_out
                .filter((l) => l.count > 0)
                .map((l) => (
                  <li key={l.reason}>{leftOutLine(l.reason, l.count)}</li>
                ))}
            </ul>
          )}

          <p className={styles.foot}>Rendered on this PC. Nothing is uploaded.</p>
        </Inspector>
      </div>
    </div>
  );
}

type PreviewProps = {
  kind: Kind;
  report: ReturnType<typeof useIspReport>['data'];
  list: ReturnType<typeof useInventory>['data'];
  label: string;
  generatedMs: number;
  error: string | null;
  loading: boolean;
};

function PreviewBody({ kind, report, list, label, generatedMs, error, loading }: PreviewProps) {
  if (error) return <p role={error === INVENTORY_NOT_HOME ? undefined : 'alert'} className={styles.note}>{error}</p>;
  if (loading) return null;
  if (kind === 'isp' && report) {
    return (
      <div className={styles.page}>
        <IspReport report={report} />
      </div>
    );
  }
  if (kind === 'inventory' && list) {
    return (
      <div className={styles.page}>
        <InventoryReport list={list} generatedMs={generatedMs} label={label} />
      </div>
    );
  }
  return <p className={styles.note}>{NO_NETWORK_TEXT}</p>;
}

/**
 * The provider's name for the complaint; saved on blur and Enter. `handle.settle` saves a name not
 * yet sent and resolves once the save in flight has finished (saved or not) and the reports are rebuilt.
 */
function ProviderField({ handle }: { handle: Ref<ProviderHandle> }) {
  const settings = useSettings();
  const save = useSetIspName();
  const saved = settings.data?.isp_name ?? '';
  const [draft, setDraft] = useState(saved);
  const sent = useRef(saved);
  const pending = useRef<Promise<void> | null>(null);
  useEffect(() => {
    setDraft(saved);
    sent.current = saved;
  }, [saved]);

  const commit = (): Promise<void> => {
    if (draft === sent.current) return pending.current ?? Promise.resolve();
    sent.current = draft;
    // mutateAsync resolves after the hook's onSuccess, which waits for the reports to refetch.
    const p = save.mutateAsync(draft).then(
      (clean) => {
        sent.current = clean;
        setDraft(clean);
      },
      // Not saved: blurring again retries. The error shows under the field.
      () => {
        sent.current = saved;
      },
    );
    pending.current = p;
    void p.finally(() => {
      if (pending.current === p) pending.current = null;
    });
    return p;
  };
  useImperativeHandle(handle, () => ({ settle: commit }));
  const submit = (e: FormEvent) => {
    e.preventDefault();
    void commit();
  };

  return (
    <form className={styles.field} onSubmit={submit}>
      <label htmlFor="isp-name">Your provider</label>
      <input
        id="isp-name"
        className={styles.input}
        value={draft}
        maxLength={60}
        placeholder="e.g. Acme Broadband"
        autoComplete="off"
        onChange={(e) => setDraft(e.target.value)}
        onBlur={() => void commit()}
      />
      {save.isError && <p role="alert" className={styles.error}>{errorText(save.error)}</p>}
    </form>
  );
}
