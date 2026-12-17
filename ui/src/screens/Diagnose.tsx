import { useEffect, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { Link, useSearchParams } from 'react-router-dom';
import { Button } from '../components/Button';
import { Inspector } from '../components/Inspector';
import { Kbd } from '../components/Kbd';
import { LatencyChart } from '../components/LatencyChart';
import { Segmented } from '../components/Segmented';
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
import type { Tone } from './diagnoseFormat';
import { clock, duration, kindName, LAYER_NAMES, when } from './overviewFormat';
import styles from './Diagnose.module.css';

const NOW = 'now';
const PAST = 3;
const STEPS = 6;
/** The exact error strings commands.rs sends (straight apostrophes), and how this screen words them. */
const KNOWN_ERRORS: Record<string, string> = {
  'No network yet': 'No network yet. Connect and try again.',
  'That incident is no longer available.': 'That incident is no longer available.',
  "Couldn't run the test. Try again.": 'Couldn’t run the test. Try again.',
  "Couldn't read history.": 'Couldn’t read history.',
};

/** Command errors reach the UI as plain strings; only the calm known ones are shown, anything else reads as `fallback`. */
function calm(e: unknown, fallback: string): string {
  return KNOWN_ERRORS[errorText(e)] ?? fallback;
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
  const progress = useDiagnoseProgress();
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

  const clockNow = Date.now();
  const recent = (incidents.data ?? []).slice(0, PAST).reverse();
  const options = [
    ...recent.map((i) => ({ value: String(i.id), label: dayLabel(i.start_ms, clockNow) })),
    { value: NOW, label: 'Right now' },
  ];

  const layerKey = diagnosis ? `${selected}:${diagnosis.to_ms}` : '';
  const index = diagnosis ? (layer?.key === layerKey ? layer.index : defaultRow(diagnosis.verdict)) : 0;
  const done = progress?.done ?? 0;

  return (
    <div className={styles.layout}>
      <div className={styles.content}>
        <div className={styles.top}>
          <h1 className={styles.h1}>Diagnose</h1>
          <div className={styles.controls}>
            <Segmented label="Problem time" options={options} value={selected} onChange={setPicked} />
            <Button variant="primary" disabled={run.isPending} onClick={start}>
              {run.isPending ? `Testing… ${done} of ${progress?.total ?? STEPS}` : 'Run test now'} <Kbd>R</Kbd>
            </Button>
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
      ? calm(error, selected === NOW ? 'Couldn’t run the test. Try again.' : 'Couldn’t read history.')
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
  const tone = verdictTone(verdict);
  const trouble = incident ? `${duration(incident.start_ms, incident.end_ms)} · ${kindName(incident.worst).toLowerCase()}` : 'Live check';
  const range = incident
    ? `${when(diagnosis.from_ms, Date.now())}–${clock(diagnosis.to_ms)}`
    : `Last ${Math.max(1, Math.round((diagnosis.to_ms - diagnosis.from_ms) / 60_000))} min`;
  return (
    <section aria-labelledby="verdict-h" className={styles.verdict}>
      <h2 id="verdict-h" className={styles.srOnly}>Verdict</h2>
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

function Dot({ tone, children }: { tone: Tone; children: string }) {
  return (
    <span className={`${styles.result} ${styles[tone]}`}>
      <span className={styles.dot} aria-hidden="true" />
      <span className={styles.resultText}>{children}</span>
    </span>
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
                  <Dot tone={r.tone}>{r.label}</Dot>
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
                <Dot tone={s.tone}>{s.label}</Dot>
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
        {LAYER_NAMES[l.layer]} <Dot tone={r.tone}>{r.label}</Dot>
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
