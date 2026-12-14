import { useState } from 'react';
import styles from './Sparkline.module.css';

type Props = {
  values: (number | null)[];
  color: 'var(--s1)' | 'var(--s2)';
  label: string;
  /** Formats a bucket's value for the tooltip and the text summary. */
  format?: (v: number) => string;
  /** Names the time of a bucket for the tooltip. */
  timeAt?: (index: number) => string;
};

const W = 200;
const H = 26;
const PAD = 2;

/** Runs of consecutive non-null points; a null breaks the line. */
function runs(points: ({ x: number; y: number } | null)[]): { x: number; y: number }[][] {
  const out: { x: number; y: number }[][] = [];
  let cur: { x: number; y: number }[] = [];
  for (const p of points) {
    if (p) cur.push(p);
    else if (cur.length) {
      out.push(cur);
      cur = [];
    }
  }
  if (cur.length) out.push(cur);
  return out;
}

export function Sparkline({ values, color, label, format = String, timeAt }: Props) {
  const [hover, setHover] = useState<number | null>(null);
  const present = values.filter((v): v is number => v != null);
  const lo = present.length && Math.min(...present) < 0 ? Math.min(...present) : 0;
  const hi = present.length ? Math.max(...present) : 1;
  const span = hi - lo || 1;
  const step = values.length > 1 ? W / (values.length - 1) : 0;
  const y = (v: number) => H - PAD - ((v - lo) / span) * (H - 2 * PAD);
  const points = values.map((v, i) => (v == null ? null : { x: i * step, y: y(v) }));
  const lines = runs(points);

  const summary = present.length
    ? `${label}: ${present.length} readings, from ${format(Math.min(...present))} to ${format(hi)}`
    : `${label}: no readings`;

  const onMove = (e: React.MouseEvent<HTMLDivElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    if (!r.width || values.length === 0) return;
    const i = Math.round(((e.clientX - r.left) / r.width) * (values.length - 1));
    setHover(Math.min(values.length - 1, Math.max(0, i)));
  };
  const hv = hover == null ? null : values[hover];

  return (
    <div className={styles.wrap} onMouseMove={onMove} onMouseLeave={() => setHover(null)}>
      <svg
        className={styles.svg}
        viewBox={`0 0 ${W} ${H}`}
        preserveAspectRatio="none"
        role="img"
        aria-label={summary}
      >
        {lines.map((run, i) => {
          // A lone point still needs two coordinates to draw as a dot.
          const pts = run.length === 1 ? [run[0], run[0]] : run;
          return (
            <polyline
              key={i}
              points={pts.map((p) => `${p.x.toFixed(1)},${p.y.toFixed(1)}`).join(' ')}
              fill="none"
              stroke={color}
              strokeWidth={1.5}
              strokeLinecap="round"
              strokeLinejoin="round"
              vectorEffect="non-scaling-stroke"
            />
          );
        })}
      </svg>
      {hover != null && (
        <div className={styles.tip} style={{ left: `${values.length > 1 ? (hover / (values.length - 1)) * 100 : 0}%` }}>
          {hv == null ? 'no reading' : format(hv)}
          {timeAt ? ` · ${timeAt(hover)}` : ''}
        </div>
      )}
    </div>
  );
}
