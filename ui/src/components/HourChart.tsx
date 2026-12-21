import { memo, useMemo, useState } from 'react';
import { runs } from './LatencyChart';
import styles from './HourChart.module.css';

type Hour = { hour: number; p95_ms: number | null; minutes: number };
type Props = { hours: Hour[]; thresholdMs: number };

const W = 600;
const TOP = 8;
const BASE = 136;

const Plot = memo(function Plot({ values, max, thresholdMs }: { values: (number | null)[]; max: number; thresholdMs: number }) {
  const n = values.length;
  const x = (i: number) => ((i + 0.5) / n) * W;
  const y = (v: number) => BASE - (Math.min(v, max) / max) * (BASE - TOP);
  const ty = y(thresholdMs);
  return (
    <svg className={styles.svg} viewBox={`0 0 ${W} 140`} preserveAspectRatio="none" aria-hidden="true">
      <line x1={0} y1={BASE} x2={W} y2={BASE} stroke="var(--line2)" strokeWidth={1} vectorEffect="non-scaling-stroke" />
      <line x1={0} y1={ty} x2={W} y2={ty} stroke="var(--warn)" strokeWidth={1} strokeDasharray="4 4" vectorEffect="non-scaling-stroke" />
      {runs(values, x, y).map((run, i) => {
        const pts = run.length === 1 ? [run[0], run[0]] : run;
        return (
          <polyline
            key={i}
            points={pts.map((p) => `${p.x.toFixed(1)},${p.y.toFixed(1)}`).join(' ')}
            fill="none"
            stroke="var(--s1)"
            strokeWidth={1.5}
            strokeLinecap="round"
            strokeLinejoin="round"
            vectorEffect="non-scaling-stroke"
          />
        );
      })}
    </svg>
  );
});

export function HourChart({ hours, thresholdMs }: Props) {
  const [hover, setHover] = useState<number | null>(null);
  const n = hours.length;
  const values = useMemo(() => hours.map((h) => h.p95_ms), [hours]);
  const max = Math.max(20, Math.ceil(Math.max(0, thresholdMs, ...values.filter((v): v is number => v != null)) / 20) * 20);
  const pct = hover == null ? 0 : ((hover + 0.5) / n) * 100;
  const h = hover == null ? null : hours[hover];
  const hh = (i: number) => `${String(hours[i]?.hour ?? i).padStart(2, '0')}:00`;
  return (
    <div className={styles.box}>
      <div className={styles.legend}>
        <span className={`${styles.ref} mono`}>slow above {thresholdMs} ms</span>
        <span className={`${styles.scale} mono`}>0–{max} ms</span>
      </div>
      <div className={styles.plot} onMouseLeave={() => setHover(null)}>
        <Plot values={values} max={max} thresholdMs={thresholdMs} />
        <div className={styles.cols} role="img" aria-label={`Typical worst response time by hour of day, 0 to ${max} ms`}>
          {hours.map((_, i) => (
            <div key={i} data-hour={i} className={styles.col} onMouseOver={() => setHover(i)} />
          ))}
        </div>
        {h && hover != null && (
          <>
            <div className={styles.cursor} style={{ left: `${pct}%` }} />
            <div className={`${styles.tip} mono`} style={{ left: `${pct > 62 ? pct - 24 : pct + 1.5}%` }}>
              {h.p95_ms == null ? `${hh(hover)} · no data` : `${hh(hover)} · p95 ${Math.round(h.p95_ms)} ms · ${h.minutes} min`}
            </div>
          </>
        )}
      </div>
      {n > 0 && (
        <div className={`${styles.times} mono`}>
          <span>00:00</span>
          <span>12:00</span>
          <span>23:00</span>
        </div>
      )}
    </div>
  );
}
