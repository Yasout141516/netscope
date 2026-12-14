import type { ReactNode } from 'react';
import styles from './Banner.module.css';

/** A calm notice. The tone only changes the accent; the message is always text. */
export function Banner({ tone = 'info', children }: { tone?: 'info' | 'warn' | 'bad'; children: ReactNode }) {
  return (
    <div role={tone === 'info' ? 'status' : 'alert'} className={`${styles.banner} ${styles[tone]}`}>
      {children}
    </div>
  );
}
