import type { MonitorHealth, StoreHealth } from '../ipc/bindings';
import { THEMES, useActiveTheme } from '../theme/theme';
import styles from './StatusBar.module.css';

export type StatusValues = { rtr?: number | null; net?: number | null; dns?: number | null };

function monitor(health: MonitorHealth): { text: string; tone: string } {
  if (health === 'Running') return { text: '● monitoring', tone: styles.ok };
  if (health === 'Stalled') return { text: '● stalled', tone: styles.bad };
  return { text: `● paused: ${health.Paused.reason}`, tone: styles.warn };
}

const ms = (label: string, v?: number | null) => `${label} ${v == null ? '–' : `${Math.round(v)}ms`}`;

export function StatusBar({ health, store, values }: { health: MonitorHealth; store: StoreHealth; values: StatusValues }) {
  const m = monitor(health);
  const active = useActiveTheme();
  const theme = THEMES.find((t) => t.id === active)?.name;
  return (
    <footer className={`${styles.bar} mono`}>
      <span className={m.tone}>{m.text}</span>
      {store !== 'Ok' && (
        <span className={styles.warn}>
          ● history not saving ({store.Failing.buffered} waiting)
        </span>
      )}
      <span>{ms('rtr', values.rtr)}</span>
      <span>{ms('net', values.net)}</span>
      <span>{ms('dns', values.dns)}</span>
      <span className={styles.right}>theme: {theme}</span>
    </footer>
  );
}
