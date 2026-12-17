import { useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { Banner } from '../components/Banner';
import { Button } from '../components/Button';
import { Inspector } from '../components/Inspector';
import { Kbd } from '../components/Kbd';
import { Segmented } from '../components/Segmented';
import { errorText, useNetwork, useSetProfile } from '../ipc/client';
import { useDevices, useScanDevices, useScanProgress } from '../ipc/devices';
import type { DeviceList, DeviceRow } from '../ipc/devices';
import { DeviceInspector } from './DeviceInspector';
import {
  brand,
  eventTime,
  isNamed,
  isTyping,
  matches,
  NO_ROUTER_ID,
  SCANNING_OFF,
  subline,
  summary,
  VPN_PAUSE,
} from './devicesFormat';
import type { DeviceFilter } from './devicesFormat';
import { clock } from './overviewFormat';
import styles from './Devices.module.css';

const FILTERS: { value: DeviceFilter; label: string }[] = [
  { value: 'All', label: 'All' },
  { value: 'New', label: 'New' },
  { value: 'Named', label: 'Named' },
];

export function Devices() {
  const network = useNetwork();
  const setProfile = useSetProfile();
  const list = useDevices();
  const scan = useScanDevices();
  const [filter, setFilter] = useState<DeviceFilter>('All');
  const [query, setQuery] = useState('');
  const [picked, setPicked] = useState<string | null>(null);

  const data: DeviceList | null | undefined = list.data;
  const devices = data?.devices;
  const home = network?.profile === 'Home' && !network.identity_fallback;
  const canScan = home && !network.vpn;

  const start = (scope: 'Capped' | 'Full') => {
    if (!canScan || scan.isPending) return;
    scan.mutate(scope);
  };
  const startRef = useRef(start);
  startRef.current = start;
  useEffect(() => {
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key.toLowerCase() !== 's' || e.ctrlKey || e.metaKey || e.altKey || isTyping(e.target)) return;
      startRef.current('Capped');
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  // Hidden devices stay out of the table unless the filter box finds them.
  const shown = useMemo(() => {
    const q = query.trim();
    return (devices ?? []).filter((d) => {
      if (q) return matches(d, q);
      if (d.hidden) return false;
      return filter === 'All' || (filter === 'New' ? d.is_new : isNamed(d));
    });
  }, [devices, filter, query]);
  const selected = shown.find((d) => d.mac === picked) ?? shown[0];

  const fresh = useMemo(
    () => (devices ?? []).filter((d) => d.is_new && !d.hidden).sort((a, b) => b.first_seen_ms - a.first_seen_ms),
    [devices],
  );
  const review = () => {
    setQuery('');
    setFilter('New');
    setPicked(fresh[0].mac);
  };

  if (!network || network.network_id === null) {
    return (
      <div className={styles.content}>
        <h1 className={styles.h1}>Devices</h1>
        <p className={styles.note}>No network yet. Connect and try again.</p>
      </div>
    );
  }

  if (!home) {
    return (
      <div className={styles.content}>
        <h1 className={styles.h1}>Devices</h1>
        <section className={styles.off} aria-label="Scanning is off">
          <p className={styles.detail}>{SCANNING_OFF}</p>
          {network.identity_fallback ? (
            <p className={styles.detail}>{NO_ROUTER_ID}</p>
          ) : (
            <div>
              <Button
                variant="primary"
                disabled={setProfile.isPending}
                onClick={() => setProfile.mutate({ networkId: network.network_id!, profile: 'Home' })}
              >
                Mark this network as Home
              </Button>
              {setProfile.isError && <p role="alert" className={styles.error}>Couldn’t save that. Please try again.</p>}
            </div>
          )}
        </section>
      </div>
    );
  }

  const last = data?.last_scan ?? null;
  const fullError = scan.isError && scan.variables === 'Full';
  return (
    <div className={styles.layout}>
      <div className={styles.content}>
        <div className={styles.top}>
          <div>
            <h1 className={styles.h1}>Devices</h1>
            <p className={`${styles.sub} mono`}>{summary(data?.online ?? 0, data?.new_count ?? 0, last)}</p>
          </div>
          <div className={styles.controls}>
            <Segmented label="Show" options={FILTERS} value={filter} onChange={setFilter} />
            <input
              type="text"
              className={styles.filter}
              aria-label="Filter by name, IP, MAC or brand"
              placeholder="Filter"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
            />
            <ScanButton pending={scan.isPending} disabled={!canScan} onScan={() => start('Capped')} />
          </div>
        </div>

        {scan.isError && !fullError && <p role="alert" className={styles.error}>{errorText(scan.error)}</p>}
        {network.vpn && <p className={styles.note}>{VPN_PAUSE}</p>}

        {last?.capped_from != null && (
          <div className={styles.cap}>
            <p className={styles.detail}>
              This network has {last.capped_from.toLocaleString('en-US')} addresses. NetScope scanned the{' '}
              {last.addresses.toLocaleString('en-US')} around this PC.
            </p>
            <Button disabled={!canScan || scan.isPending} onClick={() => start('Full')}>
              Scan all {last.capped_from.toLocaleString('en-US')}
            </Button>
            {fullError && <span role="alert" className={styles.error}>{errorText(scan.error)}</span>}
          </div>
        )}

        {fresh.length > 0 && (
          <Banner>
            <div className={styles.alert}>
              <span className={styles.dot} aria-hidden="true" />
              <span>
                {fresh.length === 1 ? (
                  <>
                    <span className={styles.warn}>New device</span> joined at {clock(fresh[0].first_seen_ms)}:{' '}
                    {fresh[0].ip}, {fresh[0].vendor ?? (fresh[0].private_mac ? 'private MAC' : 'unknown brand')}. Do you
                    recognise it?
                  </>
                ) : (
                  `${fresh.length} new devices joined. Do you recognise them?`
                )}
              </span>
              <Button onClick={review}>Review</Button>
            </div>
          </Banner>
        )}

        {list.isError && <p role="alert" className={styles.error}>{errorText(list.error)}</p>}
        {devices?.length === 0 ? (
          <p className={styles.note}>No scan yet. Press Scan to find devices on this network.</p>
        ) : (
          devices && <DeviceTable rows={shown} selected={selected?.mac} onPick={setPicked} />
        )}

        {data && <EventLog events={data.events} />}
      </div>

      <div className={styles.inspector}>
        {selected ? (
          <DeviceInspector device={selected} others={(devices ?? []).filter((d) => d.mac !== selected.mac)} canIdentify={canScan} />
        ) : (
          <Inspector title="Inspector">
            <p className={styles.detail}>Pick a device to see how it was identified.</p>
          </Inspector>
        )}
      </div>
    </div>
  );
}

/** Reads the scan's progress itself, so a progress event re-renders only this button. */
function ScanButton({ pending, disabled, onScan }: { pending: boolean; disabled: boolean; onScan: () => void }) {
  const progress = useScanProgress();
  const label = !pending
    ? 'Scan'
    : !progress
      ? 'Scanning…'
      : `${progress.phase === 'Sweep' ? 'Scanning…' : 'Identifying…'} ${progress.done} of ${progress.total}`;
  return (
    <Button variant="primary" disabled={disabled || pending} onClick={onScan}>
      {label} <Kbd>S</Kbd>
    </Button>
  );
}

function DeviceTable({ rows, selected, onPick }: { rows: DeviceRow[]; selected: string | undefined; onPick: (mac: string) => void }) {
  const body = useRef<HTMLTableSectionElement>(null);
  const index = rows.findIndex((d) => d.mac === selected);
  const onKeyDown = (e: KeyboardEvent) => {
    const step = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const next = Math.min(rows.length - 1, Math.max(0, index + step));
    if (rows[next]) onPick(rows[next].mac);
    body.current?.querySelectorAll('button')[next]?.focus();
  };
  return (
    <div className={styles.tableWrap}>
      <table className={styles.table}>
        <caption className={styles.srOnly}>Devices on this network</caption>
        <thead>
          <tr>
            <th scope="col">Device</th>
            <th scope="col">IP address</th>
            <th scope="col">MAC address</th>
            <th scope="col">Brand</th>
            <th scope="col">Status</th>
          </tr>
        </thead>
        <tbody ref={body} onKeyDown={onKeyDown}>
          {rows.map((d) => {
            const sub = subline(d);
            return (
              <tr key={d.mac} className={d.mac === selected ? styles.on : undefined}>
                <th scope="row">
                  <button type="button" className={styles.pick} aria-pressed={d.mac === selected} onClick={() => onPick(d.mac)}>
                    {d.display_name}
                  </button>
                  <div className={sub.warn ? styles.subWarn : styles.subLine}>{sub.text}</div>
                </th>
                <td className="mono">{d.ip}</td>
                <td className="mono">{d.mac}</td>
                <td>{brand(d)}</td>
                <td className={d.online ? styles.ok : styles.dim}>{d.online ? '● Online' : '● Offline'}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function EventLog({ events }: { events: DeviceList['events'] }) {
  return (
    <section aria-labelledby="events-h">
      <h2 id="events-h" className={styles.h2}>Recent device events</h2>
      {events.length ? (
        <div className={`${styles.log} mono`} role="region" aria-labelledby="events-h" tabIndex={0}>
          {events.map((e, i) => (
            <div key={i}>
              <span className={styles.dim}>{eventTime(e.ts_ms)}</span> <span className={e.kind === 'device.joined' ? styles.warn : undefined}>{e.kind}</span> {e.ip} {e.mac} {e.detail}
            </div>
          ))}
        </div>
      ) : (
        <p className={styles.note}>Nothing has happened on this network yet.</p>
      )}
    </section>
  );
}
