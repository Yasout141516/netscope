import { useState } from 'react';
import { useLocation } from 'react-router-dom';
import { useNetwork } from '../ipc/client';
import { NAV } from '../routes';
import { THEMES, useActiveTheme } from '../theme/theme';
import { Button } from './Button';
import { Kbd } from './Kbd';
import { ThemeMenu } from './ThemeMenu';
import styles from './TitleBar.module.css';

type WindowAction = 'minimize' | 'toggleMaximize' | 'close';

// Loaded on click so the shell also renders in a plain browser and in jsdom.
async function windowAction(action: WindowAction) {
  try {
    const { getCurrentWindow } = await import('@tauri-apps/api/window');
    await getCurrentWindow()[action]();
  } catch {
    /* not running inside Tauri */
  }
}

export function TitleBar() {
  const [menuOpen, setMenuOpen] = useState(false);
  const { pathname } = useLocation();
  const screenName = NAV.find((n) => n.path === pathname)?.label ?? 'Overview';
  const active = useActiveTheme();
  const themeName = THEMES.find((t) => t.id === active)?.name;
  const network = useNetwork();
  const place = network?.network_id ? network.label : 'NetScope';

  return (
    <header className={styles.bar} data-tauri-drag-region>
      <svg width="14" height="14" viewBox="0 0 16 16" aria-hidden="true">
        <circle cx="8" cy="8" r="6.5" fill="none" stroke="currentColor" strokeWidth="1.5" />
        <circle cx="8" cy="8" r="2" fill="currentColor" />
      </svg>
      <span className={styles.crumb} data-tauri-drag-region>
        {place} <span aria-hidden="true">/</span> <span className={styles.here}>{screenName}</span>
      </span>
      <Button className={styles.search}>
        Search or run a command <Kbd>Ctrl K</Kbd>
      </Button>
      <Button
        className={styles.themeBtn}
        data-theme-toggle
        aria-haspopup="menu"
        aria-expanded={menuOpen}
        onClick={() => setMenuOpen((o) => !o)}
      >
        <span className={styles.swatches} aria-hidden="true">
          <span className={styles.sw0} />
          <span className={styles.sw1} />
          <span className={styles.sw2} />
        </span>
        {themeName}
      </Button>
      <div className={styles.controls}>
        <button type="button" aria-label="Minimise" onClick={() => windowAction('minimize')}>
          –
        </button>
        <button type="button" aria-label="Maximise" onClick={() => windowAction('toggleMaximize')}>
          ▢
        </button>
        <button type="button" aria-label="Close" onClick={() => windowAction('close')}>
          ✕
        </button>
      </div>
      {menuOpen && <ThemeMenu onClose={() => setMenuOpen(false)} />}
    </header>
  );
}
