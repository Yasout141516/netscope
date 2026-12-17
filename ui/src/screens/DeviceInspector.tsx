import { useEffect, useRef, useState } from 'react';
import { Button } from '../components/Button';
import { Inspector } from '../components/Inspector';
import { Kbd } from '../components/Kbd';
import { errorText } from '../ipc/client';
import { useIdentifyDevice, useMergeDevices, useRenameDevice, useSetDeviceKnown } from '../ipc/devices';
import type { DeviceRow } from '../ipc/devices';
import { clock } from './overviewFormat';
import { brand, firstSeen, isTyping, KIND_LABEL, portsText } from './devicesFormat';
import styles from './Devices.module.css';

export function DeviceInspector({ device: d, others, canIdentify }: { device: DeviceRow; others: DeviceRow[]; canIdentify: boolean }) {
  const known = useSetDeviceKnown();
  const identify = useIdentifyDevice();
  const markKnown = () => !d.known && known.mutate({ mac: d.mac, known: true });
  const copyIp = () => void navigator.clipboard?.writeText(d.ip)?.catch(() => {});
  const identifyAgain = () => canIdentify && !identify.isPending && identify.mutate(d.mac);

  const actions = useRef({ markKnown, copyIp, identifyAgain });
  actions.current = { markKnown, copyIp, identifyAgain };
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.ctrlKey || e.metaKey || e.altKey || isTyping(e.target)) return;
      const a = actions.current;
      const k = e.key.toLowerCase();
      if (k === 'k') a.markKnown();
      else if (k === 'c') a.copyIp();
      else if (k === 'i') a.identifyAgain();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  const now = Date.now();
  return (
    <Inspector title="Inspector">
      <h3 className={styles.name}>{d.display_name}</h3>
      <dl className={`${styles.facts} mono`}>
        <dt>status</dt>
        <dd className={d.online ? styles.ok : styles.dim}>
          {d.online ? '● Online' : `● Offline · last seen ${clock(d.last_seen_ms)}`}
        </dd>
        <dt>type</dt>
        <dd>{KIND_LABEL[d.kind]}</dd>
        <dt>ip</dt>
        <dd>{d.ip}</dd>
        <dt>mac</dt>
        <dd>{d.mac}</dd>
        <dt>brand</dt>
        <dd>{brand(d)}</dd>
        <dt>first seen</dt>
        <dd>{firstSeen(d, now)}</dd>
      </dl>
      <div>
        <h3 className={styles.h3}>How it was identified</h3>
        <p className={styles.why}>{d.identified_by}</p>
      </div>
      <div>
        <h3 className={styles.h3}>Open ports</h3>
        <p className={`${styles.ports} mono`}>{portsText(d)}</p>
      </div>
      <RenameField key={d.mac} device={d} />
      <div className={styles.buttons}>
        <Button variant="primary" disabled={d.known || known.isPending} onClick={markKnown}>
          {d.known ? 'Known' : 'Mark as known'} <Kbd>K</Kbd>
        </Button>
        <Button onClick={copyIp}>
          Copy IP <Kbd>C</Kbd>
        </Button>
        <Button disabled={!canIdentify || identify.isPending} onClick={identifyAgain}>
          Identify again <Kbd>I</Kbd>
        </Button>
      </div>
      {known.isError && <p role="alert" className={styles.error}>{errorText(known.error)}</p>}
      {identify.isError && <p role="alert" className={styles.error}>{errorText(identify.error)}</p>}
      {d.private_mac && <MergeField key={d.mac} device={d} others={others} />}
      <p className={styles.help}>
        Select a row with the mouse or <Kbd>↑</Kbd> <Kbd>↓</Kbd>. Names you give a phone persist when it changes its
        private MAC.
      </p>
    </Inspector>
  );
}

/** Saves on Enter or blur, reverts on Escape; an empty name clears it. */
function RenameField({ device: d }: { device: DeviceRow }) {
  const rename = useRenameDevice();
  const saved = d.user_name ?? '';
  const [text, setText] = useState(saved);
  // What was last sent, so Enter followed by blur sends once.
  const sent = useRef(saved);
  const commit = () => {
    const name = text.trim();
    if (name === sent.current) return;
    const before = sent.current;
    sent.current = name;
    rename.mutate({ mac: d.mac, name: name || null }, { onError: () => (sent.current = before) });
  };
  return (
    <label className={styles.field}>
      Your name for it
      <input
        type="text"
        className={styles.input}
        value={text}
        placeholder={d.display_name}
        onChange={(e) => setText(e.target.value)}
        onBlur={commit}
        onKeyDown={(e) => {
          if (e.key === 'Enter') commit();
          else if (e.key === 'Escape') setText(sent.current);
        }}
      />
      {rename.isError && <span role="alert" className={styles.error}>{errorText(rename.error)}</span>}
    </label>
  );
}

/**
 * Only offline devices can be merged in: a MAC that is still answering would be
 * found again by the next sweep and come back as a new device. The router and
 * this PC are never another device's private MAC.
 */
function MergeField({ device: d, others }: { device: DeviceRow; others: DeviceRow[] }) {
  const merge = useMergeDevices();
  const [other, setOther] = useState('');
  const candidates = others.filter((o) => !o.online && o.kind !== 'Router' && o.kind !== 'ThisPc');
  return (
    <div className={styles.field}>
      <label className={styles.field}>
        Same device as…
        <select className={styles.input} value={other} onChange={(e) => setOther(e.target.value)}>
          <option value="">Pick a device</option>
          {candidates.map((o) => (
            <option key={o.mac} value={o.mac}>
              {o.display_name} · {o.ip}
            </option>
          ))}
        </select>
      </label>
      <div>
        <Button disabled={!other || merge.isPending} onClick={() => merge.mutate({ macA: d.mac, macB: other })}>
          Merge
        </Button>
      </div>
      {merge.isError && <span role="alert" className={styles.error}>{errorText(merge.error)}</span>}
    </div>
  );
}
