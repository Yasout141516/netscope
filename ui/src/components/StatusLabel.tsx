import type { LayerState } from '../ipc/bindings';
import styles from './StatusLabel.module.css';

export type Tone = 'ok' | 'warn' | 'bad' | 'dim';

const LABELS: Record<LayerState, string> = {
  Ok: 'Healthy',
  Slow: 'Slow',
  Down: 'Down',
  Asleep: 'Asleep',
  NotUsed: 'Not used',
};

const TONES: Record<LayerState, Tone> = {
  Ok: 'ok',
  Slow: 'warn',
  Down: 'bad',
  Asleep: 'dim',
  NotUsed: 'dim',
};

type Props = (
  | { state: LayerState | null }
  | { tone: Tone; text: string }
) & {
  /** Colour the word as well as the dot. */
  tinted?: boolean;
  className?: string;
};

/**
 * A status as a dot plus a word, so colour is never the only signal: a monitor `state` (`null`: no recent
 * reading), or any `tone` and `text`.
 */
export function StatusLabel(props: Props) {
  const { tone, text } =
    'state' in props
      ? props.state
        ? { tone: TONES[props.state], text: LABELS[props.state] }
        : { tone: 'dim' as const, text: 'No recent reading' }
      : props;
  const classes = [styles.label, styles[tone], props.tinted && styles.tinted, props.className];
  return (
    <span className={classes.filter(Boolean).join(' ')}>
      <span className={styles.dot} aria-hidden="true" />
      {text}
    </span>
  );
}
