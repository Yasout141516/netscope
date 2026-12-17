import { useState } from 'react';
import { clock } from '../screens/overviewFormat';
import styles from './LatencyChart.module.css';

type Series = { label: string; values: (number | null)[] };
type Props = { first: Series; second: Series; fromMs: number; bucketMs: number };
type Pt = { x: number; y: number };

const W = 600;
const TOP = 8;
const BASE = 136;

/** Runs of consecutive readings; a timeout breaks the line. */
function runs(values: (number | null)[], x: (i: number) => number, y: (v: number) => number): Pt[][] {
  const out: Pt[][] = [];
  let cur: Pt[] = [];
  values.forEach((v, i) => {
    if (v == null) {
      if (cur.length) out.push(cur);
      cur = [];
    } else cur.push({ x: x(i), y: y(v) });
  });
  if (cur.length) out.push(cur);
  return out;
}

export function LatencyChart({ first, second, fromMs, bucketMs }: Props) {
  const [hover, setHover] = useState<number | null>(null);
  const n = Math.max(first.values.length, second.values.length);
  const present = [...first.values, ...second.values].filter((v): v is number => v != null);
  const max = Math.max(20, Math.ceil(Math.max(0, ...present) / 20) * 20);
  const x = (i: number) => ((i + 0.5) / n) * W;
  const y = (v: number) => BASE - (Math.min(v, max) / max) * (BASE - TOP);
  const timeAt = (i: number) => clock(fromMs + i * bucketMs);
  const show = (v: number | null | undefined) => (v == null ? 'timeout' : `${Math.round(v)} ms`);
  const pct = hover == null ? 0 : ((hover + 0.5) / n) * 100;

  const line = (s: Series, color: string, width: number) =>
    runs(s.values, x, y).map((run, i) => {
      // A lone reading still needs two coordinates to draw as a dot.
      const pts = run.length === 1 ? [run[0], run[0]] : run;
      return (
        <polyline
          key={`${color}${i}`}
          points={pts.map((p) => `${p.x.toFixed(1)},${p.y.toFixed(1)}`).join(' ')}
          fill="none"
          stroke={color}
          strokeWidth={width}
          strokeLinecap="round"
          strokeLinejoin="round"
          vectorEffect="non-scaling-stroke"
        />
      );
    });

  const summary = `Response time for ${first.label} and ${second.label}, 0 to ${max} ms, from ${timeAt(0)} to ${timeAt(Math.max(0, n - 1))}`;

  return (
    <div className={styles.box}>
      <div className={styles.legend}>
        <span>
          <span className={styles.key} style={{ borderTopColor: 'var(--s1)' }} aria-hidden="true" />
          {first.label}
        </span>
        <span>
          <span className={styles.key} style={{ borderTopColor: 'var(--s2)' }} aria-hidden="true" />
          {second.label}
        </span>
        <span className={`${styles.scale} mono`}>0–{max} ms</span>
      </div>
      <div className={styles.plot} onMouseLeave={() => setHover(null)}>
        <svg className={styles.svg} viewBox={`0 0 ${W} 140`} preserveAspectRatio="none" aria-hidden="true">
          {[8, 40, 72, 104].map((gy) => (
            <line key={gy} x1={0} y1={gy} x2={W} y2={gy} stroke="var(--line)" strokeWidth={1} vectorEffect="non-scaling-stroke" />
          ))}
          <line x1={0} y1={BASE} x2={W} y2={BASE} stroke="var(--line2)" strokeWidth={1} vectorEffect="non-scaling-stroke" />
          {line(first, 'var(--s1)', 1.5)}
          {line(second, 'var(--s2)', 2)}
        </svg>
        <div className={styles.cols} role="img" aria-label={summary}>
          {Array.from({ length: n }, (_, i) => (
            <div key={i} data-bucket={i} className={styles.col} onMouseOver={() => setHover(i)} />
          ))}
        </div>
        {hover != null && (
          <>
            <div className={styles.cursor} style={{ left: `${pct}%` }} />
            <div className={`${styles.tip} mono`} style={{ left: `${pct > 62 ? pct - 24 : pct + 1.5}%` }}>
              <div className={styles.tipTime}>{timeAt(hover)}</div>
              <div>
                <span style={{ color: 'var(--s1)' }}>{first.label}</span> {show(first.values[hover])}
              </div>
              <div>
                <span style={{ color: 'var(--s2)' }}>{second.label}</span> {show(second.values[hover])}
              </div>
            </div>
          </>
        )}
      </div>
      {n > 0 && (
        <div className={`${styles.times} mono`}>
          <span>{timeAt(0)}</span>
          <span>{timeAt(Math.floor((n - 1) / 2))}</span>
          <span>{timeAt(n - 1)}</span>
        </div>
      )}
    </div>
  );
}
