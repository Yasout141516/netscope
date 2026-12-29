import { useState } from 'react';
import { Link } from 'react-router-dom';
import { useQueryClient } from '@tanstack/react-query';
import { Banner } from '../components/Banner';
import { Button } from '../components/Button';
import { Inspector } from '../components/Inspector';
import { Segmented } from '../components/Segmented';
import { Sparkline } from '../components/Sparkline';
import { StatusLabel } from '../components/StatusLabel';
import { dismissRecovery, useNetwork, useOverview, useRecoveredFrom, useSetProfile, useStoreHealth } from '../ipc/client';
import type { IncidentRow, LayerRow, Overview as OverviewData, Range } from '../ipc/client';
import {
  clock,
  duration,
  formatLoss,
  formatValue,
  headline,
  incidentCode,
  incidentDetail,
  kindName,
  LAYER_NAMES,
  RANGES,
  when,
} from './overviewFormat';
import { culpritText } from './diagnoseFormat';
import styles from './Overview.module.css';

const MAX_LOG = 10;
const WAITING = ['Pc', 'Wifi', 'Router', 'Dns', 'Isp', 'Internet'] as const;

export function Overview() {
  const [range, setRange] = useState<Range>('H1');
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const overview = useOverview(range);
  const network = useNetwork();
  const store = useStoreHealth();
  const recoveredFrom = useRecoveredFrom();
  const qc = useQueryClient();
  const setProfile = useSetProfile();
  const data = overview.data;
  const rangeInfo = RANGES.find((r) => r.value === range)!;

  const incidents = data ? [...(data.open_incident ? [data.open_incident] : []), ...data.recent].slice(0, MAX_LOG) : [];
  // The open incident, else the newest one; a click picks another.
  const fallback = data?.open_incident ?? data?.recent[0] ?? null;
  const shown = incidents.find((i) => i.id === selectedId) ?? fallback;
  const now = overview.liveAt || Date.now();
  const historyEnd = overview.historyAt || now;
  const fallbackIdentity = !!network?.identity_fallback && network.network_id === data?.network_id;

  return (
    <div className={styles.layout}>
      <div className={styles.content}>
        <div className={styles.top}>
          <h1 className={styles.h1}>Overview</h1>
          <Segmented
            label="Range"
            options={RANGES.map((r) => ({ value: r.value, label: r.label }))}
            value={range}
            onChange={setRange}
          />
        </div>

        {recoveredFrom && (
          <Banner onDismiss={() => dismissRecovery(qc, recoveredFrom)}>
            NetScope found its history file damaged, so it started a new one. Readings from now on are saved as usual.
            The old file was kept at <span className="mono">{recoveredFrom}</span>.
          </Banner>
        )}
        {store && store !== 'Ok' && (
          <Banner tone="bad">History isn’t being saved — {store.Failing.reason}</Banner>
        )}
        {network?.vpn && (
          <Banner>A VPN is on. Router and provider readings go through it, so they may look worse than they are.</Banner>
        )}
        {data?.profile === 'Unknown' && fallbackIdentity && (
          <Banner>
            NetScope can’t identify this network’s router, so it won’t be treated as your home network. Basic
            monitoring carries on as usual.
          </Banner>
        )}
        {data?.profile === 'Unknown' && !fallbackIdentity && (
          <Banner>
            <div className={styles.ask}>
              <strong>Is this your network?</strong>
              <span>NetScope only runs its extra checks on networks you say are yours.</span>
              <span className={styles.askButtons}>
                <Button
                  variant="primary"
                  disabled={setProfile.isPending}
                  onClick={() => setProfile.mutate({ networkId: data.network_id, profile: 'Home' })}
                >
                  Home
                </Button>
                <Button
                  disabled={setProfile.isPending}
                  onClick={() => setProfile.mutate({ networkId: data.network_id, profile: 'NotMine' })}
                >
                  Not mine
                </Button>
              </span>
              {setProfile.isError && <span role="alert">Couldn’t save that. Please try again.</span>}
            </div>
          </Banner>
        )}

        <Status data={data ?? null} failed={overview.isError} />

        <div className={styles.tableWrap}>
          <table className={styles.table}>
            <thead>
              <tr>
                <th scope="col">Layer</th>
                <th scope="col">Status</th>
                <th scope="col">Now</th>
                <th scope="col">Last {rangeInfo.label}</th>
                <th scope="col">p95</th>
                <th scope="col">Loss</th>
              </tr>
            </thead>
            <tbody>
              {data
                ? data.layers.map((l) => <LayerRowView key={l.layer} row={l} now={historyEnd} rangeMs={rangeInfo.ms} />)
                : WAITING.map((layer) => (
                    <tr key={layer}>
                      <th scope="row">{LAYER_NAMES[layer]}</th>
                      <td className={styles.dim}>{layer === 'Pc' && network?.network_id === null ? 'Not connected' : 'Waiting'}</td>
                      <td className="mono">—</td>
                      <td />
                      <td className="mono">—</td>
                      <td className="mono">—</td>
                    </tr>
                  ))}
            </tbody>
          </table>
        </div>

        <section aria-label="Activity log">
          <h2 className={styles.h2}>Activity</h2>
          <div className={`${styles.log} mono`}>
            {incidents.length === 0 && <div className={styles.dim}>Nothing to report yet.</div>}
            {incidents.map((i) => (
              <button key={i.id} type="button" className={styles.logRow} onClick={() => setSelectedId(i.id)}>
                <span className={styles.dim}>{when(i.start_ms, now)}</span>
                <span className={i.peak_loss_pct ? styles.bad : styles.warn}>{incidentCode(i).padEnd(14)}</span>
                <span>{incidentDetail(i)}</span>
                <span>{duration(i.start_ms, i.end_ms)}</span>
              </button>
            ))}
          </div>
        </section>
      </div>

      <div className={styles.inspector}>
        {shown ? (
          <IncidentInspector
            incident={shown}
            now={now}
            onClose={shown.id === selectedId ? () => setSelectedId(null) : undefined}
          />
        ) : (
          <Inspector title="Incident details">
            <p className={styles.empty}>
              {data ? 'No incidents recorded on this network yet.' : 'Nothing to show until the first reading.'}
            </p>
          </Inspector>
        )}
      </div>
    </div>
  );
}

function Status({ data, failed }: { data: OverviewData | null; failed: boolean }) {
  if (!data && failed) return <p className={styles.status}>Couldn’t read history. NetScope will try again on the next reading.</p>;
  if (!data) return <p className={styles.status}>Waiting for the first reading…</p>;
  const h = headline(data.layers, data.open_incident);
  return (
    <p className={styles.status}>
      <span className={`${styles.statusDot} ${styles[h.tone]}`} aria-hidden="true" />
      {h.text}
    </p>
  );
}

function LayerRowView({ row, now, rangeMs }: { row: LayerRow; now: number; rangeMs: number }) {
  const n = row.spark.length;
  const name = LAYER_NAMES[row.layer];
  const timeAt = (i: number) => clock(now - rangeMs + ((i + 0.5) * rangeMs) / n);
  return (
    <tr>
      <th scope="row">{name}</th>
      <td>
        <StatusLabel state={row.state} />
      </td>
      <td className="mono">{formatValue(row.now, row.unit)}</td>
      <td>
        <Sparkline
          values={row.spark}
          color={row.layer === 'Isp' ? 'var(--s2)' : 'var(--s1)'}
          label={name}
          format={(v) => formatValue(v, row.unit)}
          timeAt={timeAt}
        />
      </td>
      <td className="mono">{formatValue(row.p95, row.unit)}</td>
      <td className="mono">{formatLoss(row.loss_pct)}</td>
    </tr>
  );
}

function IncidentInspector({ incident, now, onClose }: { incident: IncidentRow; now: number; onClose?: () => void }) {
  const open = incident.end_ms == null;
  const culprit = culpritText(incident);
  const span = open
    ? `since ${when(incident.start_ms, now)}`
    : `${when(incident.start_ms, now)}–${clock(incident.end_ms!)}`;
  return (
    <Inspector title={`${kindName(incident.worst)} ${open ? 'has trouble' : 'had trouble'} · ${span}`} onClose={onClose}>
      <dl className={`${styles.facts} mono`}>
        <dt>worst layer</dt>
        <dd>{kindName(incident.worst)}</dd>
        <dt>loss</dt>
        <dd>{incident.peak_loss_pct == null ? '—' : formatLoss(incident.peak_loss_pct)}</dd>
        <dt>latency</dt>
        <dd>{incident.peak_rtt_ms == null ? '—' : `${Math.round(incident.peak_rtt_ms)} ms peak`}</dd>
        <dt>lasted</dt>
        <dd>{duration(incident.start_ms, incident.end_ms)}</dd>
        {culprit && (
          <>
            <dt>culprit</dt>
            <dd>{culprit}</dd>
            <dt>confidence</dt>
            <dd>{incident.confidence === 'Low' ? 'not sure' : 'high'}</dd>
          </>
        )}
      </dl>
      {culprit && (
        <Link className={styles.link} to={`/diagnose?incident=${incident.id}`}>
          Open in Diagnose
        </Link>
      )}
    </Inspector>
  );
}
