import { memo, useMemo, useState } from 'react';
import { BASE, chartStyles as chart, seriesLines, VIEW_BOX, W, yAt } from './LatencyChart';
import styles from './HourChart.module.css';

type Hour = { hour: number; p95_ms: number | null; minutes: number };
type Props = { hours: Hour[]; thresholdMs: number };

const Plot = memo(function Plot({ values, max, thresholdMs }: { values: (number | null)[]; max: number; thresholdMs: number }) {
  const ty = yAt(thresholdMs, max);
  return (
    <svg className={chart.svg} viewBox={VIEW_BOX} preserveAspectRatio="none" aria-hidden="true">
      <line x1={0} y1={BASE} x2={W} y2={BASE} stroke="var(--line2)" strokeWidth={1} vectorEffect="non-scaling-stroke" />
      <line x1={0} y1={ty} x2={W} y2={ty} stroke="var(--warn)" strokeWidth={1} strokeDasharray="4 4" vectorEffect="non-scaling-stroke" />
      {seriesLines(values, values.length, max, 'var(--s1)', 1.5)}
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
    <div className={chart.box}>
      <div className={styles.legend}>
        <span className={`${styles.ref} mono`}>slow above {thresholdMs} ms</span>
        <span className={`${chart.scale} mono`}>0–{max} ms</span>
      </div>
      <div className={chart.plot} onMouseLeave={() => setHover(null)}>
        <Plot values={values} max={max} thresholdMs={thresholdMs} />
        <div className={chart.cols} role="img" aria-label={`Typical worst response time by hour of day, 0 to ${max} ms`}>
          {hours.map((_, i) => (
            <div key={i} data-hour={i} className={chart.col} onMouseOver={() => setHover(i)} />
          ))}
        </div>
        {h && hover != null && (
          <>
            <div className={chart.cursor} style={{ left: `${pct}%` }} />
            <div className={`${chart.tip} mono`} style={{ left: `${pct > 62 ? pct - 24 : pct + 1.5}%` }}>
              {h.p95_ms == null ? `${hh(hover)} · no data` : `${hh(hover)} · p95 ${Math.round(h.p95_ms)} ms · ${h.minutes} min`}
            </div>
          </>
        )}
      </div>
      {n > 0 && (
        <div className={`${chart.times} mono`}>
          <span>00:00</span>
          <span>12:00</span>
          <span>23:00</span>
        </div>
      )}
    </div>
  );
}
