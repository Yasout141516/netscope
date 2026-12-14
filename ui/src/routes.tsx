import { Route, Routes } from 'react-router-dom';
import { Placeholder } from './screens/Placeholder';

export type NavItem = { path: string; label: string; milestone: number | null };

/** Sidebar order. Settings is pinned to the bottom by the Sidebar. */
export const NAV: NavItem[] = [
  { path: '/', label: 'Overview', milestone: null },
  { path: '/devices', label: 'Devices', milestone: 3 },
  { path: '/wifi', label: 'Wi-Fi', milestone: 4 },
  { path: '/diagnose', label: 'Diagnose', milestone: 2 },
  { path: '/monitor', label: 'Monitor', milestone: 5 },
  { path: '/reports', label: 'Reports', milestone: 5 },
  { path: '/security', label: 'Security', milestone: 6 },
  { path: '/settings', label: 'Settings', milestone: 8 },
];

export function AppRoutes() {
  return (
    <Routes>
      {/* Task 13 replaces this stub with the live Overview screen. */}
      <Route path="/" element={<h1 style={{ margin: 0, fontSize: 20, fontWeight: 600 }}>Overview</h1>} />
      {NAV.filter((n) => n.milestone !== null).map((n) => (
        <Route key={n.path} path={n.path} element={<Placeholder item={n} />} />
      ))}
    </Routes>
  );
}
