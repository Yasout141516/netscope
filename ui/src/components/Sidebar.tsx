import { NavLink } from 'react-router-dom';
import { useSecurityView } from '../ipc/security';
import { NAV } from '../routes';
import styles from './Sidebar.module.css';

const GROUPS: { heading: string; paths: string[] }[] = [
  { heading: 'Network', paths: ['/', '/devices', '/wifi', '/diagnose'] },
  { heading: 'History', paths: ['/monitor', '/reports'] },
  { heading: 'Protect', paths: ['/security'] },
];

export function Sidebar() {
  // Open Review findings; no badge off a Home network, where the view is refused.
  const security = useSecurityView();
  const openReview = security.isError ? 0 : (security.data?.open_review ?? 0);
  const link = (path: string, pinned = false) => {
    const item = NAV.find((n) => n.path === path)!;
    return (
      <NavLink
        key={path}
        to={path}
        end={path === '/'}
        className={({ isActive }) => [styles.link, isActive ? styles.on : '', pinned ? styles.pinned : ''].join(' ').trim()}
      >
        {item.label}
        {path === '/security' && openReview > 0 && (
          <>
            <span className={`${styles.badge} mono`} aria-hidden="true">{openReview}</span>
            <span className={styles.srOnly}>{openReview} to review</span>
          </>
        )}
      </NavLink>
    );
  };
  return (
    <nav className={styles.nav} aria-label="Main">
      {GROUPS.map((g) => (
        <div key={g.heading} className={styles.group}>
          <div className={styles.heading}>{g.heading}</div>
          {g.paths.map((p) => link(p))}
        </div>
      ))}
      {link('/settings', true)}
    </nav>
  );
}
