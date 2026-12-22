import { useState } from 'react';
import { Link } from 'react-router-dom';
import { Button } from '../components/Button';
import { Inspector } from '../components/Inspector';
import { Kbd } from '../components/Kbd';
import { StatusLabel } from '../components/StatusLabel';
import { useHotkeys } from '../components/useHotkeys';
import { errorText } from '../ipc/client';
import { useOpenRouterPage, useSecurity, useSetFindingStatus } from '../ipc/security';
import type { FindingStatus, FindingView, SecurityView } from '../ipc/security';
import type { Severity } from '../ipc/bindings';
import {
  ago,
  checkedPrefix,
  countBySeverity,
  findingKey,
  ignoredLast,
  portText,
  SEVERITIES,
  SEVERITY_TONE,
  SEVERITY_WORD,
  statusWord,
} from './securityFormat';
import styles from './Security.module.css';

const NO_WIFI = 'Wi-Fi checks need a Wi-Fi scan.';
const NO_ROUTER = "Couldn't find your router in the scan.";
const FOOTER = 'NetScope only scans your own network and never tries passwords.';

type Filter = 'all' | Severity;

export function Security() {
  const { query, run } = useSecurity();
  const setStatus = useSetFindingStatus();
  const openRouter = useOpenRouterPage();
  const view = query.data;
  const [filter, setFilter] = useState<Filter>('all');
  const [picked, setPicked] = useState<string | null>(null);

  const all = view?.findings ?? [];
  const counts = countBySeverity(all);
  const shown = ignoredLast(filter === 'all' ? all : all.filter((f) => f.severity === filter));
  const selected = shown.find((f) => findingKey(f) === picked) ?? shown[0];
  const canMark = !!selected && selected.severity !== 'ok';

  const checking = run.isPending;
  const recheck = () => {
    if (view && !checking) run.mutate();
  };
  // A mark is undone by marking the same way again.
  const mark = (to: Exclude<FindingStatus, 'open'>) => {
    if (!selected || !canMark || setStatus.isPending) return;
    // A re-sort must not move the selection to another finding.
    setPicked(findingKey(selected));
    setStatus.mutate({ kind: selected.kind, target: selected.target, status: selected.status === to ? 'open' : to });
  };
  const openRouterPage = () => {
    if (view?.has_router && !openRouter.isPending) openRouter.mutate();
  };
  useHotkeys({ r: recheck, m: () => mark('known'), i: () => mark('ignored'), o: openRouterPage });

  const heading = <h1 className={styles.h1}>Security</h1>;
  // A failed refetch keeps the old data, but a refusal means it no longer applies.
  if (!view || query.isError) {
    return (
      <div className={styles.content}>
        {heading}
        {query.isError && <p role="alert" className={styles.error}>{errorText(query.error)}</p>}
      </div>
    );
  }

  const errors = [run.error, setStatus.error, openRouter.error].filter((e) => e != null);
  return (
    <div className={styles.layout}>
      <div className={styles.content}>
        <div className={styles.top}>
          {heading}
          <div className={styles.controls}>
            <div role="group" aria-label="Filter by severity" className={styles.filter}>
              <FilterButton on={filter === 'all'} onClick={() => setFilter('all')}>{`All ${all.length}`}</FilterButton>
              {SEVERITIES.map((s) => (
                <FilterButton key={s} on={filter === s} onClick={() => setFilter(s)}>
                  {`${SEVERITY_WORD[s]} ${counts[s]}`}
                </FilterButton>
              ))}
            </div>
            <Button disabled={!view.has_router || openRouter.isPending} onClick={openRouterPage}>
              Open router page <Kbd>O</Kbd>
            </Button>
            <Button variant="primary" disabled={checking} onClick={recheck}>
              Re-check <Kbd>R</Kbd>
            </Button>
          </div>
        </div>
        {errors.map((e, i) => (
          <p key={i} role="alert" className={styles.error}>{errorText(e)}</p>
        ))}

        <p className={styles.status}>
          {SEVERITIES.map((s) => (
            <StatusLabel key={s} tone={SEVERITY_TONE[s]} text={`${counts[s]} ${SEVERITY_WORD[s]}`} tinted />
          ))}
          <span className={styles.sep} aria-hidden="true">·</span>
          <span>
            {checkedPrefix(view.devices_checked, view.has_router)}
            {checking ? 'Checking…' : `${view.checked_ms == null ? 'not yet' : ago(view.checked_ms, Date.now())}.`}
          </span>
        </p>
        {!view.has_router && <p className={styles.note}>{NO_ROUTER}</p>}
        {!view.wifi_checked && <p className={styles.note}>{NO_WIFI}</p>}

        <FindingsTable rows={shown} selected={selected} onPick={(f) => setPicked(findingKey(f))} />
        <Exposure rows={view.exposure} />
        <p className={styles.footer}>{FOOTER}</p>
      </div>
      <div className={styles.inspector}>
        <FindingInspector
          finding={selected}
          view={view}
          checking={checking}
          onRecheck={recheck}
          onMark={mark}
          busy={setStatus.isPending}
        />
      </div>
    </div>
  );
}

function FilterButton({ on, onClick, children }: { on: boolean; onClick: () => void; children: string }) {
  return (
    <button type="button" aria-pressed={on} className={`${styles.seg} ${on ? styles.segOn : ''}`.trim()} onClick={onClick}>
      {children}
    </button>
  );
}

function FindingsTable({
  rows,
  selected,
  onPick,
}: {
  rows: FindingView[];
  selected: FindingView | undefined;
  onPick: (f: FindingView) => void;
}) {
  if (!rows.length) return <p className={styles.note}>No findings to show.</p>;
  return (
    <div className={styles.tableWrap}>
      <table className={styles.table}>
        <caption className={styles.srOnly}>Findings</caption>
        <thead>
          <tr>
            <th scope="col">Severity</th>
            <th scope="col">Finding</th>
            <th scope="col">Where</th>
            <th scope="col">Status</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((f) => {
            const on = selected !== undefined && findingKey(f) === findingKey(selected);
            return (
              <tr key={findingKey(f)} className={`${on ? styles.on : ''} ${f.status === 'ignored' ? styles.ignored : ''}`.trim()}>
                <td>
                  <StatusLabel tone={SEVERITY_TONE[f.severity]} text={SEVERITY_WORD[f.severity]} tinted />
                </td>
                <th scope="row">
                  <button type="button" className={styles.pick} aria-pressed={on} onClick={() => onPick(f)}>
                    {f.title}
                  </button>
                </th>
                <td>{f.place}</td>
                <td className={styles.statusCell}>{statusWord(f)}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function Exposure({ rows }: { rows: SecurityView['exposure'] }) {
  return (
    <section aria-labelledby="exposure-h">
      <div className={styles.sectionHead}>
        <h2 id="exposure-h" className={styles.h2}>Exposure by device</h2>
        <Link to="/devices" className={styles.link}>Open devices</Link>
      </div>
      {rows.length ? (
        <div className={styles.tableWrap}>
          <table className={styles.table}>
            <thead>
              <tr>
                <th scope="col">Device</th>
                <th scope="col">IP</th>
                <th scope="col">Open ports</th>
                <th scope="col">MAC</th>
                <th scope="col">Result</th>
              </tr>
            </thead>
            <tbody>
              {rows.map((d) => (
                <tr key={d.mac}>
                  <th scope="row">{d.name}</th>
                  <td className="mono">{d.ip}</td>
                  <td className="mono">{d.ports.length ? d.ports.map(portText).join(', ') : 'none'}</td>
                  <td className={d.private_mac ? undefined : 'mono'}>{d.private_mac ? 'Private' : d.mac}</td>
                  <td>
                    {d.worst ? <StatusLabel tone={SEVERITY_TONE[d.worst]} text={SEVERITY_WORD[d.worst]} tinted /> : '–'}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      ) : (
        <p className={styles.note}>No devices to show.</p>
      )}
    </section>
  );
}

function FindingInspector({
  finding: f,
  view,
  checking,
  busy,
  onRecheck,
  onMark,
}: {
  finding: FindingView | undefined;
  view: SecurityView;
  checking: boolean;
  busy: boolean;
  onRecheck: () => void;
  onMark: (to: 'known' | 'ignored') => void;
}) {
  if (!f) {
    return (
      <Inspector title="Inspector">
        <p className={styles.detail}>Pick a finding to see what it means.</p>
      </Inspector>
    );
  }
  const markable = f.severity !== 'ok';
  return (
    <Inspector title="Inspector">
      <h3 className={styles.name}>{f.title}</h3>
      <dl className={`${styles.facts} mono`}>
        <dt>severity</dt>
        <dd><StatusLabel tone={SEVERITY_TONE[f.severity]} text={SEVERITY_WORD[f.severity]} tinted /></dd>
        <dt>where</dt>
        <dd>{f.place}</dd>
        <dt>status</dt>
        <dd>{statusWord(f)}</dd>
        <dt>checked</dt>
        <dd>{view.checked_ms == null ? '–' : ago(view.checked_ms, Date.now())}</dd>
      </dl>
      <div>
        <h3 className={styles.h3}>What it is</h3>
        <p className={styles.detail}>{f.what}</p>
      </div>
      <div>
        <h3 className={styles.h3}>Why it matters</h3>
        <p className={styles.detail}>{f.why}</p>
      </div>
      <div>
        <h3 className={styles.h3}>What to do</h3>
        <p className={`${styles.detail} ${styles.todo}`}>{f.todo}</p>
      </div>
      <div className={styles.actions}>
        <Button variant="primary" disabled={checking} onClick={onRecheck}>
          Re-check <Kbd>R</Kbd>
        </Button>
        {markable && (
          <>
            <Button aria-pressed={f.status === 'known'} disabled={busy} onClick={() => onMark('known')}>
              {f.status === 'known' ? 'Known' : 'Mark as known'} <Kbd>M</Kbd>
            </Button>
            <Button aria-pressed={f.status === 'ignored'} disabled={busy} onClick={() => onMark('ignored')}>
              {f.status === 'ignored' ? 'Ignored' : 'Ignore'} <Kbd>I</Kbd>
            </Button>
          </>
        )}
      </div>
    </Inspector>
  );
}
