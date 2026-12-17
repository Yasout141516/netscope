import { useEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { Button } from '../components/Button';
import { Inspector } from '../components/Inspector';
import { Kbd } from '../components/Kbd';
import { LatencyChart } from '../components/LatencyChart';
import { Segmented } from '../components/Segmented';
import { StatusLabel } from '../components/StatusLabel';
import {
  errorText,
  useDiagnoseProgress,
  useDiagnosisNow,
  useIncidentDiagnosis,
  useIncidents,
  useRunDiagnosis,
} from '../ipc/client';
import type { Diagnosis } from '../ipc/client';
import {
  dayLabel,
  defaultRow,
  hopHost,
  hopState,
  LAYER_META,
  resultOf,
  SERIES_NAMES,
  verdictTone,
} from './diagnoseFormat';
import { clock, duration, kindName, LAYER_NAMES, when } from './overviewFormat';
import styles from './Diagnose.module.css';

const NOW = 'now';
const PAST = 3;
const STEPS = 6;
const COULDNT_RUN = 'Couldn’t run the test. Try again.';
const COULDNT_READ = 'Couldn’t read history.';
/** Exact error strings commands.rs sends (straight apostrophes) that this screen words its own way. */
const REWORDED: Record<string, string> = {
  'No network yet': 'No network yet. Connect and try again.',
  "Couldn't run the test. Try again.": COULDNT_RUN,
  "Couldn't read history.": COULDNT_READ,
};
/** Exact error strings commands.rs sends that are shown as they are. */
const AS_SENT = new Set(['That incident is no longer available.']);

/** Command errors reach the UI as plain strings; only the calm known ones are shown, anything else reads as `fallback`. */
function calm(e: unknown, fallback: string): string {
  const text = errorText(e);
  return REWORDED[text] ?? (AS_SENT.has(text) ? text : fallback);
}

const isTyping = (t: EventTarget | null) =>
  t instanceof HTMLElement && (t.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(t.tagName));

export function Diagnose() {
  const [params] = useSearchParams();
  const fromUrl = Number(params.get('incident'));
  const [picked, setPicked] = useState<string | null>(null);
  const [layer, setLayer] = useState<{ key: string; index: number } | null>(null);
  const incidents = useIncidents(PAST);
  const run = useRunDiagnosis();
  const now = useDiagnosisNow();

  // A picked time wins over the link; with neither, the screen waits on "Right now".
  const selected = picked ?? (Number.isInteger(fromUrl) && fromUrl > 0 ? String(fromUrl) : NOW);
  const incidentId = selected === NOW ? null : Number(selected);
  const past = useIncidentDiagnosis(incidentId);
  const diagnosis: Diagnosis | undefined = selected === NOW ? now : past.data;
  const error = selected === NOW ? run.error : past.error;

  const start = () => {
    if (run.isPending) return;
    setPicked(NOW);
    run.mutate();
  };
  const startRef = useRef(start);
  startRef.current = start;
  useEffect(() => {
    const onKey = (e: globalThis.KeyboardEvent) => {
      if (e.key.toLowerCase() !== 'r' || e.ctrlKey || e.metaKey || e.altKey || isTyping(e.target)) return;
      startRef.current();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, []);

  // dayLabel reads only the day of "now", so the labels change at most at midnight.
  const today = new Date().setHours(0, 0, 0, 0);
  const linkedStart = past.data?.incident?.start_ms;
  const options = useMemo(() => {
    const recent = (incidents.data ?? []).slice(0, PAST).reverse();
    const shown = recent.map((i) => ({ value: String(i.id), label: dayLabel(i.start_ms, today) }));
    // A linked incident older than the three shown still reads as the selected one.
    if (selected !== NOW && !shown.some((o) => o.value === selected)) {
      shown.unshift({ value: selected, label: linkedStart == null ? 'Linked incident' : dayLabel(linkedStart, today) });
    }
    return [...shown, { value: NOW, label: 'Right now' }];
  }, [incidents.data, today, selected, linkedStart]);

  const layerKey = diagnosis ? `${selected}:${diagnosis.to_ms}` : '';
  const index = diagnosis ? (layer?.key === layerKey ? layer.index : defaultRow(diagnosis.verdict)) : 0;

  return (
    <div className={styles.layout}>
      <div className={styles.content}>
        <div className={styles.top}>
          <h1 className={styles.h1}>Diagnose</h1>
          <div className={styles.controls}>
            <Segmented label="Problem time" options={options} value={selected} onChange={setPicked} />
            <RunButton pending={run.isPending} onRun={start} />
          </div>
        </div>
        {incidents.data?.length === 0 && (
          <p className={styles.note}>No problems recorded on this network yet. Run a test any time.</p>
        )}

        <Verdict diagnosis={diagnosis} error={error} selected={selected} pending={selected !== NOW && past.isPending} />

        {diagnosis && (
          <>
            <LayerTable
              diagnosis={diagnosis}
              index={index}
              onPick={(i) => setLayer({ key: layerKey, index: i })}
            />
            <section aria-labelledby="chart-h">
              <h2 id="chart-h" className={styles.h2}>Response time during the problem</h2>
              <LatencyChart
                first={{ label: SERIES_NAMES[diagnosis.chart.first], values: diagnosis.chart.first_values }}
                second={{ label: SERIES_NAMES[diagnosis.chart.second], values: diagnosis.chart.second_values }}
                fromMs={diagnosis.from_ms}
                bucketMs={diagnosis.chart.bucket_ms}
              />
            </section>
            <RouteLog diagnosis={diagnosis} />
          </>
        )}
      </div>

      <div className={styles.inspector}>
        {diagnosis ? (
          <LayerInspector diagnosis={diagnosis} index={index} busy={run.isPending} onRetest={start} />
        ) : (
          <Inspector title="Inspector">
            <p className={styles.empty}>Pick a layer once a test has run to see what was measured.</p>
          </Inspector>
        )}
      </div>
    </div>
  );
}

/** Reads the test's progress itself, so a progress event re-renders only this button. */
function RunButton({ pending, onRun }: { pending: boolean; onRun: () => void }) {
  const progress = useDiagnoseProgress();
  return (
    <Button variant="primary" disabled={pending} onClick={onRun}>
      {pending ? `Testing… ${progress?.done ?? 0} of ${progress?.total ?? STEPS}` : 'Run test now'} <Kbd>R</Kbd>
    </Button>
  );
}

function Verdict({
  diagnosis,
  error,
  selected,
  pending,
}: {
  diagnosis: Diagnosis | undefined;
  error: unknown;
  selected: string;
  pending: boolean;
}) {
  if (!diagnosis) {
    const text = error
      ? calm(error, selected === NOW ? COULDNT_RUN : COULDNT_READ)
      : pending
        ? 'Loading…'
        : 'Run a test to check every layer now.';
    return (
      <section aria-labelledby="verdict-h" className={styles.verdict}>
        <h2 id="verdict-h" className={styles.srOnly}>Verdict</h2>
        <p className={styles.detail}>{text}</p>
      </section>
    );
  }
  const { verdict, incident } = diagnosis;
  // A failed re-test leaves the last result on screen; say so above it.
  const stale = selected === NOW && !!error;
  const tone = verdictTone(verdict);
  const live = stale ? 'Previous check' : 'Live check';
  const trouble = incident ? `${duration(incident.start_ms, incident.end_ms)} · ${kindName(incident.worst).toLowerCase()}` : live;
  const range = incident
    ? `${when(diagnosis.from_ms, Date.now())}–${clock(diagnosis.to_ms)}`
    : `Last ${Math.max(1, Math.round((diagnosis.to_ms - diagnosis.from_ms) / 60_000))} min`;
  return (
    <section aria-labelledby="verdict-h" className={styles.verdict}>
      <h2 id="verdict-h" className={styles.srOnly}>Verdict</h2>
      {stale && <p className={styles.detail}>{calm(error, COULDNT_RUN)}</p>}
      <div className={styles.verdictTop}>
        <span className={`${styles.badge} ${styles[tone]}`}>{verdict.badge}</span>
        <span className={styles.sep}>·</span>
        <span className={styles.trouble}>{trouble}</span>
        <span className={`${styles.when} mono`}>{range}</span>
      </div>
      <p className={styles.headline}>{verdict.headline}</p>
      <p className={styles.detail}>{verdict.detail}</p>
    </section>
  );
}

function LayerTable({ diagnosis, index, onPick }: { diagnosis: Diagnosis; index: number; onPick: (i: number) => void }) {
  const layers = diagnosis.verdict.layers;
  const body = useRef<HTMLTableSectionElement>(null);
  const onKeyDown = (e: KeyboardEvent) => {
    const step = e.key === 'ArrowDown' ? 1 : e.key === 'ArrowUp' ? -1 : 0;
    if (!step) return;
    e.preventDefault();
    const next = Math.min(layers.length - 1, Math.max(0, index + step));
    onPick(next);
    body.current?.querySelectorAll('button')[next]?.focus();
  };
  return (
    <div className={styles.tableWrap}>
      <table className={styles.table}>
        <caption className={styles.srOnly}>Layers tested, in order from this PC to the internet</caption>
        <thead>
          <tr>
            <th scope="col">Layer tested</th>
            <th scope="col">Result</th>
            <th scope="col">Measured</th>
            <th scope="col">Evidence</th>
          </tr>
        </thead>
        <tbody ref={body} onKeyDown={onKeyDown}>
          {layers.map((l, i) => {
            const r = resultOf(l);
            return (
              <tr key={l.layer} className={i === index ? styles.on : undefined}>
                <th scope="row">
                  <button type="button" className={styles.pick} aria-pressed={i === index} onClick={() => onPick(i)}>
                    <span className={`${styles.n} mono`}>{i + 1}</span>
                    {LAYER_NAMES[l.layer]}
                  </button>
                </th>
                <td>
                  <StatusLabel tone={r.tone} text={r.label} tinted />
                </td>
                <td className="mono">{l.measured}</td>
                <td className={styles.evidence}>{l.evidence}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function RouteLog({ diagnosis }: { diagnosis: Diagnosis }) {
  const hops = diagnosis.trace?.hops ?? [];
  return (
    <section aria-labelledby="route-h">
      <div className={styles.routeHead}>
        <h2 id="route-h" className={styles.h2}>Route to the internet at that time</h2>
        {diagnosis.trace && <span className={`${styles.traced} mono`}>traced {clock(diagnosis.trace.ts_ms)}</span>}
        <Link to="/monitor" className={styles.link}>
          See the full outage log
        </Link>
      </div>
      {hops.length ? (
        <div className={`${styles.route} mono`} role="region" aria-labelledby="route-h" tabIndex={0}>
          {hops.map((h) => {
            const s = hopState(h);
            return (
              <div key={h.ttl} className={styles.hop}>
                <span className={styles.dim}>hop {h.ttl}</span>
                <span>{hopHost(h)}</span>
                <span className={styles.right}>{h.rtt_ms == null ? 'timeout' : `${Math.round(h.rtt_ms)} ms`}</span>
                <span className={styles.right}>{h.loss_pct == null ? '–' : `${Math.round(h.loss_pct)}%`}</span>
                <StatusLabel tone={s.tone} text={s.label} tinted />
              </div>
            );
          })}
        </div>
      ) : (
        <p className={styles.note}>No route was recorded for this time.</p>
      )}
    </section>
  );
}

function LayerInspector({
  diagnosis,
  index,
  busy,
  onRetest,
}: {
  diagnosis: Diagnosis;
  index: number;
  busy: boolean;
  onRetest: () => void;
}) {
  const l = diagnosis.verdict.layers[index];
  const r = resultOf(l);
  const meta = LAYER_META[l.layer];
  return (
    <Inspector title={`Inspector · step ${index + 1} of ${STEPS}`}>
      <h3 className={styles.layerName}>
        {LAYER_NAMES[l.layer]} <StatusLabel tone={r.tone} text={r.label} tinted className={styles.layerState} />
      </h3>
      <dl className={`${styles.facts} mono`}>
        <dt>measured</dt>
        <dd>{l.measured}</dd>
        <dt>test</dt>
        <dd>{meta.test}</dd>
        <dt>healthy</dt>
        <dd>{meta.healthy}</dd>
        <dt>evidence</dt>
        <dd>{l.evidence}</dd>
      </dl>
      <div>
        <Button variant="primary" disabled={busy} onClick={onRetest}>
          Re-test
        </Button>
      </div>
    </Inspector>
  );
}
