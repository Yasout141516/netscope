import type { LayerState } from '../ipc/bindings';
import styles from './StatusLabel.module.css';

const LABELS: Record<LayerState, string> = {
  Ok: 'Healthy',
  Slow: 'Slow',
  Down: 'Down',
  Asleep: 'Asleep',
  NotUsed: 'Not used',
};

const TONE: Record<LayerState, string> = {
  Ok: styles.ok,
  Slow: styles.warn,
  Down: styles.bad,
  Asleep: styles.dim,
  NotUsed: styles.dim,
};

/** State as a dot plus a word, so colour is never the only signal. `null`: no recent reading. */
export function StatusLabel({ state }: { state: LayerState | null }) {
  return (
    <span className={`${styles.label} ${state ? TONE[state] : styles.dim}`}>
      <span className={styles.dot} aria-hidden="true" />
      {state ? LABELS[state] : 'No recent reading'}
    </span>
  );
}
