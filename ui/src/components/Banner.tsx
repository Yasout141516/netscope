import type { ReactNode } from 'react';
import styles from './Banner.module.css';

/** A calm notice. The tone only changes the accent; the message is always text. */
export function Banner({
  tone = 'info',
  children,
  onDismiss,
}: {
  tone?: 'info' | 'warn' | 'bad';
  children: ReactNode;
  /** Shows a Dismiss button. */
  onDismiss?: () => void;
}) {
  return (
    <div role={tone === 'info' ? 'status' : 'alert'} className={`${styles.banner} ${styles[tone]}`}>
      <div className={styles.text}>{children}</div>
      {onDismiss && (
        <button type="button" className={styles.dismiss} onClick={onDismiss}>
          Dismiss
        </button>
      )}
    </div>
  );
}
