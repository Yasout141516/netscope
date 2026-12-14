import type { ReactNode } from 'react';
import styles from './Inspector.module.css';

/** Right-hand detail panel. Rendered only when there is something to show. */
export function Inspector({ title, onClose, children }: { title: string; onClose?: () => void; children: ReactNode }) {
  return (
    <aside className={styles.panel} aria-label={title}>
      <div className={styles.head}>
        <h2 className={styles.title}>{title}</h2>
        {onClose && (
          <button type="button" className={styles.close} aria-label="Close details" onClick={onClose}>
            ✕
          </button>
        )}
      </div>
      <div className={styles.body}>{children}</div>
    </aside>
  );
}
