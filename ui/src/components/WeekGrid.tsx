import { cellWord } from '../screens/monitorFormat';
import styles from './WeekGrid.module.css';

type Cell = { state: string; minutes: number; incident_id: number | null };
type Props = {
  fromMs: number;
  cells: Cell[];
  outagesOnly: boolean;
  selected: number | null;
  /** Headlines of the incidents behind cells, by incident id, for the hover text. */
  titles?: ReadonlyMap<number, string>;
  /** The selected event's span; every hour that overlaps it is marked. `endMs` null means still going. */
  span?: { startMs: number; endMs: number | null } | null;
  onSelect: (index: number) => void;
};

const HOUR_LABELS = [0, 6, 12, 18, 23];

export function WeekGrid({ fromMs, cells, outagesOnly, selected, titles, span, onSelect }: Props) {
  const days = Math.ceil(cells.length / 24);
  const dayStart = (d: number) => {
    const t = new Date(fromMs);
    t.setDate(t.getDate() + d);
    return t;
  };
  return (
    <div className={styles.grid}>
      <div className={styles.corner} />
      {Array.from({ length: 24 }, (_, h) => (
        <div key={h} className={`${styles.hour} mono`} aria-hidden="true">
          {HOUR_LABELS.includes(h) ? String(h).padStart(2, '0') : ''}
        </div>
      ))}
      {Array.from({ length: days }, (_, d) => {
        const date = dayStart(d);
        const weekday = date.toLocaleString('en-GB', { weekday: 'long' });
        return [
          <div key={`l${d}`} className={styles.day}>
            {d === days - 1 ? 'today' : weekday.slice(0, 3)}
          </div>,
          ...Array.from({ length: 24 }, (_, h) => {
            const i = d * 24 + h;
            const cell = cells[i];
            if (!cell || cell.state === 'Future') return <div key={i} className={styles.future} />;
            const state = outagesOnly && cell.state === 'Slow' ? 'Normal' : cell.state;
            const title = cell.incident_id != null && (state === 'Outage' || state === 'Slow') ? titles?.get(cell.incident_id) : undefined;
            const hourText = `${weekday} ${String(h).padStart(2, '0')}:00`;
            const start = new Date(dayStart(d).setHours(h, 0, 0, 0)).getTime();
            const linked = !!span && start < (span.endMs ?? Infinity) && start + 3_600_000 > span.startMs;
            return (
              <button
                key={i}
                type="button"
                className={`${styles.cell} ${styles[state] ?? ''} ${selected === i ? styles.selected : ''} ${linked ? styles.linked : ''}`}
                aria-label={`${hourText}, ${cellWord(state)}${title ? ` \u2014 ${title}` : ''}`}
                title={`${hourText} \u00b7 ${cellWord(state)}${title ? ` \u00b7 ${title}` : ''}`}
                aria-pressed={selected === i}
                aria-current={linked ? 'true' : undefined}
                onClick={() => onSelect(i)}
              />
            );
          }),
        ];
      })}
      <div className={styles.legend}>
        {['Normal', 'Slow', 'Outage', 'Not recorded'].map((w) => (
          <span key={w} className={styles.key}>
            <span className={`${styles.swatch} ${styles[w === 'Not recorded' ? 'NotRecorded' : w]}`} aria-hidden="true" />
            {w}
          </span>
        ))}
      </div>
    </div>
  );
}
