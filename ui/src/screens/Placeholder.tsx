import type { NavItem } from '../routes';
import { ThemeGallery } from '../components/ThemeGallery';
import styles from './Placeholder.module.css';

export function Placeholder({ item }: { item: NavItem }) {
  return (
    <div className={styles.page}>
      <h1 className={styles.title}>{item.label}</h1>
      <p className={styles.note}>Arrives in M{item.milestone}</p>
      {item.path === '/settings' && <ThemeGallery />}
    </div>
  );
}
