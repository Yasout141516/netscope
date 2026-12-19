import { useEffect, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { Banner } from '../components/Banner';
import { Button } from '../components/Button';
import { ChannelChart } from '../components/ChannelChart';
import { Inspector } from '../components/Inspector';
import { Kbd } from '../components/Kbd';
import { Segmented } from '../components/Segmented';
import { useHotkeys } from '../components/useHotkeys';
import { errorText } from '../ipc/client';
import { useLocationRecheck, useOpenLocationSettings, useScanWifi, useWifi } from '../ipc/wifi';
import type { BandView, NetworkGroup, WifiView } from '../ipc/wifi';
import type { Band, LocationState } from '../ipc/bindings';
import { clock } from './overviewFormat';
import {
  ADVICE_WORD,
  BAND_LABEL,
  bandsText,
  dbm,
  defaultBand,
  eventLine,
  overlapNote,
  QUALITY,
  SECURITY_LABEL,
  WORD,
  widthText,
} from './wifiFormat';
import type { Tone } from './wifiFormat';
import styles from './Wifi.module.css';

const BANDS: { value: Band; label: string }[] = [
  { value: 'Ghz24', label: BAND_LABEL.Ghz24 },
  { value: 'Ghz5', label: BAND_LABEL.Ghz5 },
];
const STALE_MS = 60_000;
const SHOWN = 5;

const GATE_STILL_OFF =
  'Location still looks off. Turn on "Let desktop apps access your location" in Windows settings, then come back.';
const WIRED = "This PC is on a wired connection, so Wi-Fi isn't in use. Nearby networks still show when the Wi-Fi adapter is on.";
const WIFI_OFF = 'Wi-Fi is off or not connected to a network.';

const tone = (t: Tone) => styles[t.slice(2)];
const copy = (text: string) => void navigator.clipboard?.writeText(text)?.catch(() => {});
const plural = (n: number, word: string) => `${n} ${word}${n === 1 ? '' : 's'}`;
const rowName = (g: NetworkGroup) => (g.name ?? '(hidden network)') + (g.yours ? ' (you)' : '');

export function Wifi() {
  const query = useWifi();
  const scan = useScanWifi();
  const openSettings = useOpenLocationSettings();
  const view = query.data;
  const [picked, setPicked] = useState<Band | null>(null);
  const [row, setRow] = useState<string | null>(null);
  const [all, setAll] = useState(false);
  const [stillOff, setStillOff] = useState(false);

  const gate = view?.location === 'Off';
  const blocked = view?.unavailable === 'NoAdapter' || view?.unavailable === 'ServiceStopped';
  const canScan = !!view && !gate && !blocked;
  const rescan = () => {
    if (canScan && !scan.isPending) scan.mutate();
  };

  // Scans run on opening (stored scan missing or stale), on Rescan and when Location turns back on; never in the background.
  const scanLatest = useRef(rescan);
  scanLatest.current = rescan;
  const lastLocation = useRef<LocationState | undefined>(undefined);
  useEffect(() => {
    if (!view) return;
    const before = lastLocation.current;
    lastLocation.current = view.location;
    const stale = !view.scan || Date.now() - view.scan.ts_ms > STALE_MS;
    if (before === undefined ? stale : before === 'Off' && view.location === 'On') scanLatest.current();
  }, [view]);

  useLocationRecheck(gate);

  const bandChoice: Band = picked ?? defaultBand(view?.link ?? null, view?.bands ?? []);
  const bandView = view?.bands.find((b) => b.band === bandChoice);
  const advice = bandView?.advice;
  const adviceWord = ADVICE_WORD[advice?.status ?? 'NoData'];
  const copySteps = () => advice?.how && copy(advice.how);
  useHotkeys({ r: rescan, c: copySteps });

  const networks = view?.networks ?? [];
  const shown = all ? networks : networks.slice(0, SHOWN);
  const selected = shown.find((g) => g.strongest.bssid === row) ?? shown[0];

  if (!view) {
    return (
      <div className={styles.content}>
        <h1 className={styles.h1}>Wi-Fi</h1>
        {query.isError && <p role="alert" className={styles.error}>{errorText(query.error)}</p>}
      </div>
    );
  }

  const checkAgain = async () => {
    const r = await query.refetch();
    setStillOff(r.data?.location === 'Off');
  };

  const main = (
    <div className={styles.content}>
      <div className={styles.top}>
        <h1 className={styles.h1}>Wi-Fi</h1>
        <div className={styles.controls}>
          <Segmented label="Band" options={BANDS} value={bandChoice} onChange={setPicked} />
          {view.location !== 'Unknown' && <span className={styles.chip}>Location: {view.location}</span>}
          <Button variant="primary" disabled={!canScan || scan.isPending} onClick={rescan}>
            {scan.isPending ? 'Scanning…' : 'Rescan'} <Kbd>R</Kbd>
          </Button>
        </div>
      </div>
      {scan.isError && <p role="alert" className={styles.error}>{errorText(scan.error)}</p>}

      {blocked ? (
        <Unavailable view={view} />
      ) : (
        <>
          <StatusLine view={view} />
          {view.wired && <p className={styles.note}>{WIRED}</p>}
          {!view.wired && view.unavailable === 'NotConnected' && <p className={styles.note}>{WIFI_OFF}</p>}
          {gate && (
            <Banner tone="warn">
              <div className={styles.gate}>
                <div className={styles.gateText}>
                  <span className={styles.gateTitle}>
                    <span aria-hidden="true">● </span>Location is off
                  </span>
                  <span>
                    Windows 11 needs Location on to scan for networks.
                    {view.scan ? ` Showing results from the last scan at ${clock(view.scan.ts_ms)}.` : ''}
                  </span>
                  {stillOff && <span>{GATE_STILL_OFF}</span>}
                  {openSettings.isError && <p role="alert" className={styles.error}>{errorText(openSettings.error)}</p>}
                </div>
                <Button onClick={() => openSettings.mutate()}>Open Windows settings</Button>
                <Button onClick={() => void checkAgain()}>I turned it on</Button>
              </div>
            </Banner>
          )}
          <Strip view={view} bandView={bandView} band={bandChoice} />
          {bandView ? (
            <ChannelChart view={bandView} bandLabel={BAND_LABEL[bandChoice]} />
          ) : (
            <section className={styles.empty} aria-label="Channel crowding">
              <h2 className={styles.h2}>Networks per channel · {BAND_LABEL[bandChoice]}</h2>
              <p className={styles.note}>No scan yet.</p>
            </section>
          )}
          <section className={styles.advisor} aria-label="Channel advisor">
            <div className={styles.advisorBody}>
              <div className={styles.advisorHead}>
                <h2 className={styles.h2}>Channel advisor</h2>
                <span className={`${styles.note} ${tone(adviceWord.tone)}`}>
                  ● {adviceWord.text}
                </span>
              </div>
              <div className={styles.advice}>
                {advice
                  ? advice.text
                  : gate
                    ? 'Turn on Location to get a channel suggestion.'
                    : 'Scan for nearby networks to get a channel suggestion.'}
              </div>
              {advice?.how && <div className={styles.how}>{advice.how}</div>}
              {advice?.note && <div className={styles.how}>{advice.note}</div>}
            </div>
            <Button disabled={!advice?.how} onClick={copySteps}>
              Copy router steps <Kbd>C</Kbd>
            </Button>
          </section>
          <section aria-labelledby="nearby-h">
            <div className={styles.sectionHead}>
              <h2 id="nearby-h" className={styles.h2}>Nearby networks</h2>
              {networks.length > 0 && (
                <span className={styles.sub}>
                  <span>
                    {shown.length} strongest of {networks.length} ·
                  </span>
                  <Kbd>↑</Kbd>
                  <Kbd>↓</Kbd>
                  <span>to select</span>
                  {networks.length > SHOWN && (
                    <button type="button" className={styles.link} onClick={() => setAll(!all)}>
                      {all ? 'Show fewer' : `Show all ${networks.length}`}
                    </button>
                  )}
                </span>
              )}
            </div>
            {networks.length ? (
              <NetworkTable rows={shown} selected={selected?.strongest.bssid} onPick={setRow} />
            ) : (
              <p className={styles.note}>No networks to show yet.</p>
            )}
          </section>
          <section aria-labelledby="events-h">
            <h2 id="events-h" className={`${styles.h2} ${styles.sectionHead}`}>Wi-Fi events</h2>
            {view.events.length ? (
              <div className={`${styles.log} mono`} role="region" aria-labelledby="events-h" tabIndex={0}>
                {view.events.map((e, i) => (
                  <div key={i} className={e.kind === 'WeakSignal' ? styles.warn : undefined}>
                    {eventLine(e)}
                  </div>
                ))}
              </div>
            ) : (
              <p className={styles.note}>No Wi-Fi events in the last 24 hours.</p>
            )}
          </section>
        </>
      )}
      <p className={styles.footer}>Scanning uses the Windows Wi-Fi API and needs Location turned on.</p>
    </div>
  );

  return (
    <div className={styles.layout}>
      {main}
      {!blocked && (
        <div className={styles.inspector}>
          <NetworkInspector group={selected} view={view} />
        </div>
      )}
    </div>
  );
}

function Unavailable({ view }: { view: WifiView }) {
  const none = view.unavailable === 'NoAdapter';
  return (
    <section className={styles.off} aria-label="Wi-Fi unavailable">
      <h2 className={styles.offTitle}>{none ? 'No Wi-Fi adapter' : 'Wi-Fi service is off'}</h2>
      <p className={styles.detail}>
        {none
          ? 'This PC has no Wi-Fi adapter, so there is nothing to show here.'
          : "Windows' WLAN AutoConfig service isn't running. Turn Wi-Fi on in Windows settings, or start that service."}
      </p>
      {view.wired && <p className={styles.detail}>{WIRED}</p>}
    </section>
  );
}

function StatusLine({ view }: { view: WifiView }) {
  const { link, scan } = view;
  const status = link ? `Connected to ${link.ssid ?? 'Wi-Fi'} on this PC` : 'Not connected to Wi-Fi';
  return (
    <p className={styles.status}>
      <span className={link ? styles.ok : styles.dim}>● {status}</span>
      {view.address && (
        <>
          <span className={styles.sep} aria-hidden="true">·</span>
          <span className={`${styles.addr} mono`}>{view.address}</span>
        </>
      )}
      <span className={styles.sep} aria-hidden="true">·</span>
      <span>{scan ? `${plural(scan.networks, 'network')} nearby, last scan ${clock(scan.ts_ms)}` : 'Not scanned yet'}</span>
    </p>
  );
}

function Strip({ view, bandView, band }: { view: WifiView; bandView: BandView | undefined; band: Band }) {
  const { link } = view;
  const missing =
    view.unavailable === 'NotConnected' ? 'Not connected' : view.unavailable === 'LocationOff' || view.location === 'Off' ? 'Needs Location' : 'Not available';
  // The channel this PC is on; on a mesh that can differ from your strongest access point.
  const scanned = (link?.band === band ? link.channel : null) ?? bandView?.your_channel ?? null;
  // The band is unknown for a channel number that several bands share: show the number alone.
  const bandless = scanned == null && link?.band == null ? (link?.channel ?? null) : null;
  const channel = scanned ?? bandless;
  return (
    <section className={styles.strip} aria-label="Your connection">
      <div className={styles.cells}>
        <div className={styles.cell}>
          <div className={styles.cellLabel}>Your signal</div>
          <div className={`${styles.cellValue} mono`}>
            {link ? dbm(link.rssi_dbm) : '–'}
          </div>
          {link && view.quality ? (
            <div className={`${styles.cellNote} ${tone(QUALITY[view.quality])}`}>● {view.quality}</div>
          ) : (
            <div className={styles.cellNote}>{missing}</div>
          )}
        </div>
        <div className={styles.cell}>
          <div className={styles.cellLabel}>Your channel</div>
          <div className={`${styles.cellValue} mono`}>
            {channel != null ? (
              <>
                {channel} {bandless == null && <span className={styles.unit}>{BAND_LABEL[band]}</span>}
              </>
            ) : (
              '–'
            )}
          </div>
          <div className={styles.cellNote}>
            {channel == null ? missing : bandless != null ? 'Band not known' : bandView ? overlapNote(bandView.overlaps) : 'Not scanned yet'}
          </div>
        </div>
        <div className={styles.cell}>
          <div className={styles.cellLabel}>Link speed</div>
          <div className={`${styles.cellValue} mono`}>
            {link?.link_mbps != null ? (
              <>
                {link.link_mbps} <span className={styles.unit}>Mbps</span>
              </>
            ) : (
              '–'
            )}
          </div>
          <div className={styles.cellNote}>{link?.link_mbps != null ? 'This PC to the router' : missing}</div>
        </div>
      </div>
    </section>
  );
}

function NetworkTable({ rows, selected, onPick }: { rows: NetworkGroup[]; selected: string | undefined; onPick: (bssid: string) => void }) {
  const body = useRef<HTMLTableSectionElement>(null);
  const index = rows.findIndex((g) => g.strongest.bssid === selected);
  const onKeyDown = (e: KeyboardEvent) => {
    const step = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const next = Math.min(rows.length - 1, Math.max(0, index + step));
    if (rows[next]) onPick(rows[next].strongest.bssid);
    body.current?.querySelectorAll('button')[next]?.focus();
  };
  return (
    <div className={styles.tableWrap}>
      <table className={styles.table}>
        <caption className={styles.srOnly}>Nearby Wi-Fi networks</caption>
        <thead>
          <tr>
            <th scope="col">Network</th>
            <th scope="col">Signal</th>
            <th scope="col">Channel</th>
            <th scope="col">Band</th>
            <th scope="col">Security</th>
          </tr>
        </thead>
        <tbody ref={body} onKeyDown={onKeyDown}>
          {rows.map((g) => {
            const on = g.strongest.bssid === selected;
            return (
              <tr key={g.strongest.bssid} className={on ? styles.on : undefined}>
                <th scope="row">
                  <button type="button" className={styles.pick} aria-pressed={on} onClick={() => onPick(g.strongest.bssid)}>
                    {rowName(g)}
                  </button>
                </th>
                <td className="mono">{dbm(g.strongest.rssi_dbm)}</td>
                <td className="mono">{g.channels.join(' / ')}</td>
                <td>{bandsText(g.bands)}</td>
                <td>{SECURITY_LABEL[g.strongest.security]}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function NetworkInspector({ group: g, view }: { group: NetworkGroup | undefined; view: WifiView }) {
  if (!g) {
    return (
      <Inspector title="Inspector">
        <p className={styles.detail}>Scan to see the networks around this PC.</p>
      </Inspector>
    );
  }
  const word = WORD[g.word];
  const spell = g.yours
    ? view.events
        .flatMap((e) => (e.kind === 'WeakSignal' ? [e] : []))
        .sort((a, b) => b.start_ms - a.start_ms)[0]
    : undefined;
  return (
    <Inspector title="Inspector">
      <h3 className={styles.name}>{rowName(g)}</h3>
      <div className={`${styles.note} ${tone(word.tone)}`}>● {word.text}</div>
      <dl className={`${styles.facts} mono`}>
        <dt>bssid</dt>
        <dd>{g.strongest.bssid}</dd>
        <dt>signal</dt>
        <dd>{dbm(g.strongest.rssi_dbm)}</dd>
        <dt>channel</dt>
        <dd>{g.channels.join(' / ')}</dd>
        <dt>band</dt>
        <dd>{bandsText(g.bands)}</dd>
        <dt>width</dt>
        <dd>{widthText(g.widths)}</dd>
        <dt>security</dt>
        <dd>{SECURITY_LABEL[g.strongest.security]}</dd>
      </dl>
      <p className={styles.detail}>{g.note}</p>
      {spell && (
        <div className={styles.spell}>
          <span className={styles.warn}>● Weak signal</span> at <span className="mono">{clock(spell.start_ms)}</span>:{' '}
          <span className="mono">{dbm(spell.worst_dbm)}</span> for <span className="mono">{spell.minutes} min</span>.
        </div>
      )}
      <div>
        <Button variant="primary" onClick={() => copy(g.strongest.bssid)}>
          Copy BSSID
        </Button>
      </div>
    </Inspector>
  );
}
