import { useEffect, useRef } from 'react';
import { Link } from 'react-router-dom';
import { THEMES, setThemeChoice, useThemeChoice } from '../theme/theme';
import styles from './ThemeMenu.module.css';

export function ThemeMenu({ onClose }: { onClose: () => void }) {
  const choice = useThemeChoice();
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => e.key === 'Escape' && onClose();
    const onDown = (e: MouseEvent) => {
      const el = ref.current;
      // Clicks on the toggle button are handled by the button itself.
      if (el && !el.contains(e.target as Node) && !(e.target as Element).closest('[data-theme-toggle]')) onClose();
    };
    document.addEventListener('keydown', onKey);
    document.addEventListener('mousedown', onDown);
    return () => {
      document.removeEventListener('keydown', onKey);
      document.removeEventListener('mousedown', onDown);
    };
  }, [onClose]);

  return (
    <div ref={ref} role="menu" aria-label="Theme" className={styles.menu}>
      <div className={styles.heading}>Installed themes</div>
      {THEMES.map((t) => (
        <button
          key={t.id}
          type="button"
          role="menuitemradio"
          aria-checked={choice === t.id}
          className={styles.item}
          onClick={() => {
            setThemeChoice(t.id);
            onClose();
          }}
        >
          <span className={styles.swatches} data-preview={t.id} aria-hidden="true">
            <span className={styles.sw0} />
            <span className={styles.sw1} />
            <span className={styles.sw2} />
          </span>
          <span className={styles.name}>
            {t.name} <span className={styles.kind}>· {t.kind}</span>
          </span>
          <span aria-hidden="true" className={styles.check}>
            {choice === t.id ? '✓' : ''}
          </span>
        </button>
      ))}
      <button
        type="button"
        role="menuitemradio"
        aria-checked={choice === 'follow-windows'}
        className={styles.item}
        onClick={() => {
          setThemeChoice('follow-windows');
          onClose();
        }}
      >
        <span className={styles.name}>Follow Windows</span>
        <span aria-hidden="true" className={styles.check}>
          {choice === 'follow-windows' ? '✓' : ''}
        </span>
      </button>
      <div className={styles.rule} />
      <Link role="menuitem" className={styles.item} to="/settings" onClick={onClose}>
        Appearance settings
      </Link>
    </div>
  );
}
