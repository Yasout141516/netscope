import { memo, useMemo, useState } from 'react';
import { clock } from '../screens/overviewFormat';
import styles from './LatencyChart.module.css';

type Series = { label: string; values: (number | null)[] };
type Props = { first: Series; second: Series; fromMs: number; bucketMs: number };
export type Pt = { x: number; y: number };

/** The plot's viewBox geometry, shared with HourChart. */
export const W = 600;
export const TOP = 8;
export const BASE = 136;
export const VIEW_BOX = `0 0 ${W} 140`;

/** The hover and tooltip styles, shared with HourChart. */
export { styles as chartStyles };

/** The y of `v` on a 0..`max` scale; values over `max` sit at the top. */
export const yAt = (v: number, max: number): number => BASE - (Math.min(v, max) / max) * (BASE - TOP);

/** Runs of consecutive readings; a timeout breaks the line. */
export function runs(values: (number | null)[], x: (i: number) => number, y: (v: number) => number): Pt[][] {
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

/** One series as polylines over `n` evenly spaced columns; a gap breaks the line. */
export function seriesLines(values: (number | null)[], n: number, max: number, color: string, width: number) {
  const x = (i: number) => ((i + 0.5) / n) * W;
  return runs(values, x, (v) => yAt(v, max)).map((run, i) => {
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
}

type PlotProps = { first: Series['values']; second: Series['values']; n: number; max: number };

/** The grid and both lines. Memoised: a hover change re-renders only the cursor and tooltip. */
const Plot = memo(function Plot({ first, second, n, max }: PlotProps) {
  return (
    <svg className={styles.svg} viewBox={VIEW_BOX} preserveAspectRatio="none" aria-hidden="true">
      {[8, 40, 72, 104].map((gy) => (
        <line key={gy} x1={0} y1={gy} x2={W} y2={gy} stroke="var(--line)" strokeWidth={1} vectorEffect="non-scaling-stroke" />
      ))}
      <line x1={0} y1={BASE} x2={W} y2={BASE} stroke="var(--line2)" strokeWidth={1} vectorEffect="non-scaling-stroke" />
      {seriesLines(first, n, max, 'var(--s1)', 1.5)}
      {seriesLines(second, n, max, 'var(--s2)', 2)}
    </svg>
  );
});

export function LatencyChart({ first, second, fromMs, bucketMs }: Props) {
  const [hover, setHover] = useState<number | null>(null);
  const n = Math.max(first.values.length, second.values.length);
  const max = useMemo(() => {
    const present = [...first.values, ...second.values].filter((v): v is number => v != null);
    return Math.max(20, Math.ceil(Math.max(0, ...present) / 20) * 20);
  }, [first.values, second.values]);
  const timeAt = (i: number) => clock(fromMs + i * bucketMs);
  const show = (v: number | null | undefined) => (v == null ? 'timeout' : `${Math.round(v)} ms`);
  const pct = hover == null ? 0 : ((hover + 0.5) / n) * 100;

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
        <Plot first={first.values} second={second.values} n={n} max={max} />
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
