import { useState } from 'react';
import { THEMES, setThemeChoice, useActiveTheme, useThemeChoice } from '../theme/theme';
import styles from './ThemeGallery.module.css';

/** Appearance section of Settings: six theme cards plus Follow Windows. */
export function ThemeGallery() {
  const choice = useThemeChoice();
  const active = useActiveTheme();
  const follow = choice === 'follow-windows';
  const [saveFailed, setSaveFailed] = useState(false);
  const pick = (c: Parameters<typeof setThemeChoice>[0]) => {
    void setThemeChoice(c).then((saved) => setSaveFailed(!saved));
  };
  return (
    <section aria-labelledby="h-theme" className={styles.section}>
      <div className={styles.head}>
        <div>
          <h2 id="h-theme" className={styles.h2}>
            Theme
          </h2>
          <p className={styles.sub}>Click a theme to try it. The whole window changes straight away.</p>
        </div>
        <label className={styles.follow}>
          <span>
            Follow Windows <span className={styles.muted}>(Paper by day, Graphite at night)</span>
          </span>
          <input
            type="checkbox"
            role="switch"
            checked={follow}
            aria-label="Follow Windows light and dark mode"
            onChange={() => pick(follow ? active : 'follow-windows')}
          />
        </label>
      </div>
      {saveFailed && (
        <p role="alert" className={styles.sub}>
          Couldn’t save this theme, so it may reset next time NetScope starts.
        </p>
      )}
      <div className={styles.grid}>
        {THEMES.map((t) => (
          <button
            key={t.id}
            type="button"
            data-preview={t.id}
            aria-pressed={choice === t.id}
            className={choice === t.id ? `${styles.card} ${styles.on}` : styles.card}
            onClick={() => pick(t.id)}
          >
            <span className={styles.preview} aria-hidden="true">
              <span className={styles.bar} />
              <span className={styles.dots}>
                <span className={styles.s1} />
                <span className={styles.s2} />
                <span className={styles.ok} />
              </span>
            </span>
            <span className={styles.name}>{t.name}</span>
            <span className={styles.kind}>{t.kind}</span>
            {choice === t.id && <span className={styles.badge}>Active</span>}
          </button>
        ))}
      </div>
    </section>
  );
}
